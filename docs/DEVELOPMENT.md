# QuickAI 开发文档

轻量便携的 AI 助手。Tauri 2（Rust）+ Vite + React 19 + TypeScript，Windows only。

本文是仓库唯一的开发文档，按当前代码实况整理。所有命令数、事件名、文件路径均以源码为准。

---

## 1. 项目定位与核心原则

**工具只提供能力，不提供模型。** 一切模型统一抽象成 `base_url + api_key + model` 三元组；本地 Ollama 与云端服务在代码里没有区别，只是 `base_url` 不同。

| 维度 | 设计 |
|---|---|
| 形态 | 全局快捷键（默认 `Alt+Space`）唤起主窗口、秒开、托盘常驻；窗口有折叠态（小窗），是同一个主窗口，不是独立窗口 |
| 核心理念 | 所有 AI 能力统一抽象成三元组；核心只做能力调度与工具路由，不内置任何模型 |
| 插件原则 | 核心对插件一无所知：插件起来后就是一个 OpenAI 兼容地址；删目录即消失，不污染主配置 |
| 声明式 | 插件用 `config_ui` 声明配置字段，核心通用渲染，不认识具体插件 |
| 许可 | 核心代码未引入 GPL/AGPL；可选插件 web-tool 内嵌的 SearXNG 是 AGPL-3.0，不随仓库分发 |

---

## 2. 环境搭建

| 工具 | 版本 | 安装方式 |
|---|---|---|
| Git | 2.55+ | `winget install --id Git.Git -e` |
| Node.js | 24.x | `winget install --id OpenJS.NodeJS.LTS -e` |
| Rust | 1.98+ | 官网 `rustup-init.exe` |
| MSVC 生成工具 | 14.44+ | VS Build Tools，勾选「C++ 桌面开发」+ Windows SDK（必需，否则 Rust 无法链接） |
| pnpm | 12.x | 见下方「依赖安装」 |
| WebView2 | - | Win11 自带 |

```powershell
git clone <repo> assistant
cd assistant
pnpm install --config.node-linker=hoisted
pnpm tauri dev
```

**依赖安装（本机实测）**：

- 项目级 `.npmrc` 固定 `registry=https://registry.npmmirror.com/`——本机直连 npmjs.org 超时，pnpm 12 的 supply-chain 校验会卡在 "Failed to fetch metadata"。若你那边能直连官方源，删掉这一行即可。
- `pnpm-workspace.yaml` 里的 `onlyBuiltDependencies: [esbuild]` 必须保留，否则 esbuild 安装脚本被 pnpm 12 拦截，vite 起不来。
- tauri 前后端版本必须同一 minor：Rust 侧 Cargo.toml 写的是宽松 `"2"`，`cargo update` 会拉到最新 minor，而 npm 侧按 package.json 范围装，两边 minor 不同会直接拒绝构建。用 `pnpm tauri info` 检查，末尾列出 mismatched 就是还没对齐。

图标：`src-tauri/icons/` 需要 `32x32.png`、`128x128.png`、`128x128@2x.png`、`icon.ico`，缺失会构建失败。生成脚本 `scripts/gen-icons.ps1`。

---

## 3. 目录结构

```
assistant/
├── index.html
├── package.json / pnpm-lock.yaml / pnpm-workspace.yaml / .npmrc
├── vite.config.ts / tsconfig.json
├── build.cmd                   # toolchain PATH + 关旧进程 + tauri build --no-bundle（不启动）
├── scripts/                    # 全部相对路径，换电脑不用改
│   ├── _env.cmd                # 公共环境准备，被其它脚本 call；不含绝对路径
│   ├── build_run.cmd           # 主力入口：vite build + tauri build + 启动 exe
│   ├── build_portable.cmd      # 便携版打包
│   ├── check.cmd               # 一键校验：命令登记比对 + pnpm build + cargo check
│   ├── check_commands.ps1      # 比对 #[tauri::command] 与 generate_handler! 名单
│   ├── test.cmd                # vitest + cargo test --lib
│   ├── install2.cmd            # pnpm 安装（npmmirror + hoisted）
│   └── gen-icons.ps1           # 生成图标
├── docs/                       # 本文件 + agent 机制在本文第 9 节
├── plugins/                    # 与 exe 同级（plugins_root = 兄弟目录）
│   ├── video-tool/             # 工具：video_info / video_frames
│   ├── voice-tool/             # 工具：tts_speak / tts_voices
│   └── web-tool/               # 工具：web_search / web_fetch，内嵌 SearXNG
├── src/                        # 前端（React 19 + TS）
│   ├── main.tsx / App.tsx / styles.css / utils.ts
│   ├── lib/                    # api.ts（接口层）、commands.ts（锚点指令）、notify.ts、commands.test.ts
│   └── components/             # ChatView / ConversationPanel / SettingsView / FloatSidebarToggle / Field / icons
│       ├── chat/               # pieces.tsx / icons.tsx
│       └── settings/           # HostsSection / ToolsSection / StorageSection / HotkeySection / BehaviorSection / VoiceSection
└── src-tauri/
    ├── Cargo.toml / tauri.conf.json / capabilities/default.json / icons/
    └── src/                    # 24 个 .rs
        ├── main.rs             # 入口，转调 lib::run
        ├── lib.rs              # 命令注册（generate_handler!，69 个）、AppState、run()
        ├── agent.rs            # Agent 主循环 run_conversation、run_tool、截断、审批
        ├── chat.rs / commands_*.rs / skill_io.rs / windowing.rs  # 命令实现（按职责分文件）
        ├── config.rs           # 配置模型、能力槽、读写、默认值
        ├── provider.rs         # 模型调用（流式/工具）、生图、生视频、图床上传
        ├── store.rs / db.rs    # Turn 三层体块、SQLite schema、数据目录解析
        ├── kb.rs / library.rs / skill_io.rs / presets.rs
        ├── tools.rs / file_io.rs / router.rs / plugin.rs
        ├── events.rs / persist.rs
```

---

## 4. 架构

### 4.1 数据流

```
用户输入 → ChatView
  → invoke("send_message", { text, attachments })
  → chat.rs 读取 config，挑能力槽对应的 provider
  → provider.rs 发 HTTP（流式 SSE）
  → 每收到一段 emit("chat://chunk")，前端 onChunk 追加渲染
  → 结束 emit("chat://done")
```

HTTP 请求放在 Rust 侧而不是前端：绕过 WebView 的 CORS 限制、API Key 不暴露给前端。

### 4.2 Tauri 命令

命令总数 **69**，全部在 `lib.rs::run` 的 `generate_handler![...]` 登记。加了命令忘了登记不会报错，只会在前端表现为 "command not found"。`scripts/check_commands.ps1` 比对源码 `#[tauri::command]` 与登记表，有出入就报错退出，已挂进 `scripts/check.cmd` 第一步。

按职责分组：

| 组 | 文件 | 命令（部分） |
|---|---|---|
| 配置与系统 | commands_app.rs | `get_config` / `save_config` / `set_hotkey` / `portable_mode` / `set_data_dir` / `create_backup` / `list_skills` / `save_prompts` |
| 会话与轮次 | commands_conv.rs | `list_conversations` / `create_conversation` / `create_turn` / `append_step` / `add_out` / `finalize_turn` / `reset_turn` / `clear_conversation` |
| 对话 | chat.rs | `send_message` / `regenerate_chat` |
| 媒体 | commands_media.rs | `generate_image` / `generate_video` / `list_models` |
| 语音 | commands_voice.rs | `speak` / `voice_audio` / `voice_cleanup` / `stt_transcribe` |
| Agent 与工具 | commands_agent.rs | `list_tools` / `set_tool_config` / `approve_tool` / `list_tool_grants` / `cancel_turn` / `resolve_interactive` |
| 插件 | commands_app.rs | `plugin_status` / `start_plugin` / `stop_plugin` / `restart_plugin` / `rescan_plugins` / `save_plugin_config` |
| 窗口 | windowing.rs | `set_panel_docked` / `set_always_on_top` / `set_dialog_open` / `hide_window` / `set_window_left_edge` / `set_window_right_edge` / `set_window_min_width` |
| 工作空间 | commands_app.rs | `fs_list_workspace_dir` / `fs_read_workspace_file` / `fs_save_attachment` / `fs_*_workspace_entry` / `open_path_externally` |
| 记忆与知识 | commands_app.rs | `list_all_memories` / `delete_memory` / `generate_embedding` |
| 图床 | commands_app.rs | `list_image_host_presets` |

会话/轮次写入一律走第 7 节的四个入口。

### 4.3 前端事件

后端发出、前端订阅的事件一一对应，订阅集中在 `src/lib/api.ts`。

| 事件 | 载荷 | 说明 |
|---|---|---|
| `chat://chunk` | string | 流式增量文本 |
| `chat://error` / `chat://done` | string / - | 错误 / 本次回复结束 |
| `chat://usage` | `{prompt_tokens, completion_tokens, total_tokens, elapsed_ms}` | 一轮累计用量 |
| `chat://think` / `chat://toolargs` / `chat://round` | - | 思考过程 / 工具参数 / 轮次 |
| `step://event` | `{phase, name, source, ...}` | 统一过程步骤，`source` = `agent` / `manual` |
| `media://result` | `MediaResult` | 产出（生图、生视频共用） |
| `video://progress` | string | 视频生成进度文案 |
| `tool://approve` | `{id, name, arguments}` | 危险工具审批请求，见第 10 节 |
| `plugin://status` | `PluginStatus[]` | 插件运行状态 |
| `plan://update` | `{conversation_id, plan}` | 计划卡刷新 |
| `child://state` | `{conversation_id, state}` | 子会话状态 |
| `ws://mutated` | - | 工作空间内容变更 |

**事件顺序有讲究**：产出类事件会触发前端收尾并清空当前轮次 id，必须排在过程步骤事件之后发射，否则 `done` 会丢失。

---

## 5. 配置模型

配置文件 `%APPDATA%\com.quickai.app\config.json`，始终在此，不随数据目录搬。

`AppConfig` 带 `#[serde(default)]`——新增字段时务必保留这个属性，否则旧配置反序列化会失败并被静默重置。

```jsonc
{
  "providers": [
    { "id": "p_xxx", "name": "DeepSeek", "base_url": "https://api.deepseek.com/v1",
      "api_key": "sk-...", "capabilities": ["chat", "vision", "image", "video", "embedding"] }
  ],
  "chat": { "provider_id": "p_xxx", "model": "deepseek-chat" },
  "vision": null, "image": null, "video": null, "embedding": null,
  "agent": { "enabled": true, "tool_choice": "auto", "max_rounds": 6 },
  "hotkey": "Alt+Space",
  "data_dir": null,
  "image_hosts": [], "params_chat": {}, "params_image": {}, "params_video": {},
  "tool_cfg": {}, "disabled_tools": []
}
```

能力槽共 5 个：`chat` / `vision` / `image` / `video` / `embedding`，名字的唯一登记处是 `config.rs::CAP_KEYS`。

| 能力 | HTTP 端点 | 实现 |
|---|---|---|
| chat | `POST /chat/completions`（stream=true） | `provider.rs::stream_chat` |
| vision | 同上，content 用数组带 `image_url` | `chat.rs` |
| image | `POST /images/generations` | `provider.rs::generate_image` |
| video | `POST /video/generations`，失败再试 `/videos/generations` | `provider.rs::generate_video` |
| embedding | `POST /embeddings` | `provider.rs::generate_embedding`，消费者见第 9 节知识库工具 |

默认值定义在 `config.rs::impl Default for AppConfig`：`providers` 空、五个能力槽空、`hotkey = Alt+Space`、`auto_hide_on_blur = false`、`always_on_top = false`、`pinned = false`（侧边栏非常驻）、`collapsed = false`（启动一律主窗口形态）、窗口尺寸 `None`（用 `tauri.conf.json` 的 470×660 并居中）。

**能力 → 接口的两处联动必须保持**：

1. 服务配置里点模型名填入时，除写能力槽外还要给该服务补上能力标签（`SettingsView.tsx::fillSlot`）。
2. 删除服务时清掉所有引用它的槽位（`SettingsView.tsx::removeProvider`）。

插件服务不参与这套联动：其能力由插件自己声明（`provides` ∪ `config_ui[].capability`），运行时注入，不写进主配置。

**数据目录优先级**：环境变量 `QUICKAI_HOME` > `AppConfig.data_dir` > Tauri `app_data_dir`。实现在 `config.rs::home_override` → `db.rs::data_dir`。

---

## 6. 构建与校验

```powershell
pnpm build                         # 只编译前端（约 1 秒）
pnpm tauri dev                     # 开发模式，前端热更新
pnpm tauri build --no-bundle       # 产出 src-tauri/target/release/quickai.exe
scripts\check.cmd                  # 一键校验（约 20 秒）
scripts\test.cmd                   # 测试
npx tsc --noEmit                   # 类型检查（vite build 不做，必须单独跑）
```

构建前先关掉正在运行的应用，否则 exe 被占用导致链接失败——`build.cmd` 会先 `taskkill`、等 2 秒给防抖落盘留时间，仍存活才 `/F`。

`check.cmd` 三步：命令登记比对 → `pnpm build` → `cargo check`。升级依赖后、换机器后、隔一阵回来时先跑它。

**测试**：`scripts\test.cmd` = `vitest run`（`src/lib/commands.test.ts`）+ `cargo test --lib`。当前只测纯函数：`@` 引用菜单触发时机、`/` 命令剥离与模式解析、`merge_steps` 的 start/done 配对、`tool_limits` 三态。原则是"改坏了不会报错、界面照常渲染但行为悄悄漂移"的规则才值得测；UI、窗口几何、网络调用靠人点。

---

## 7. 会话存储：Turn 三层体块

会话不是扁平消息，而是「轮次（Turn）」列表。一轮 = 一个体块，固定三层：

```
Turn
├─ user     用户输入           各模式一致
├─ process  过程步骤 + 总耗时   各模式一致（无步骤时 steps 为空数组，记录保留）
└─ outs     产出数组           因情况而异
```

`outs` 是 `Turn` 的字段，渲染时整块排在 `process` 之后，**结构上不可能有输出跑到输入之前**。后端定义在 `store.rs`，前端同名定义在 `src/lib/api.ts`。

**统一写入流程（四个入口，所有模式共用）**：

```
createTurn → appendStep → addOut → finalizeTurn
```

按 `turnId` 定点写入对应层，绝不按数组位置 append。四种模式（对话 / Agent / 绘图 / 视频）走完全相同的四步。重新生成用 `reset_turn` 定点清空第 2、3 层，保留第 1 层。

**上下文切断**：`clear_conversation` 写 `conversation.context_cleared_at`，不插 divider；`build_prior` 只取 `created_at >= context_cleared_at` 的轮次，记录本身保留供导出。

**喂给模型的上下文**：`build_prior` 只取每轮的第 1 层 + 第 3 层中的 `text` 产出。第 2 层过程步骤绝不进 messages（否则 provider 报 `unknown variant process` 400）；媒体产出、错误产出也不进。

**存储文件**（都在 `<data_dir>`）：

| 文件 | 内容 |
|---|---|
| `conversations.db` | 对话（SQLite，唯一、不可重建）。`conversations` 表 + `summary` / `summarized_upto` 字段 |
| `memory.db` | 长期记忆（`memories` 表，8 列），由 `db.rs::mem_init` 初始化 |
| `knowledge.db` | 知识库（`knowledge` 表，含 embedding BLOB），由 `kb.rs::kb_init` 初始化 |
| `skills/<触发名>/SKILL.md` | 技能，按条目分文件，`refs/` 放参考文件 |
| `prompts/<名称>.md` | 提示词模板 |

**历史检索**：走 `LIKE '%词%'` 全表扫描 + 多词 AND 叠加，不用全文索引。FTS5（trigram / unicode61）实测对中文无效——trigram 把中文当分隔符丢弃，unicode61 把整句合成一个 token。`conversations_fts` 表在 `db.rs::setup` 里 `DROP TABLE IF EXISTS`。推理依据写在 `db.rs` 文件头注释里。

**会话内压缩**：`lib.rs::maybe_compress` 每轮写完后判断，未压缩部分 > 24 轮才触发，保留最近 8 轮完整；摘要 `summary` 与 `summarized_upto` 随 body 落库，不重复压同一段。与「清空上下文」是两回事：清空是用户主动丢弃，压缩是自动行为，记录一条不少。

**导出与备份是两件事**：

- `export_conversations(dir)` 导出 Markdown（给人看 / 交给别的工具），有损：媒体只留占位、过程步骤经 `store::merge_steps` 做 start/done 配对合并（入参只写在 start 上）。
- `create_backup(dir)` 原样拷 `conversations.db` + `config.json` + `skills/` + `prompts/` + `image_hosts.presets.json`，拷前先 `db::checkpoint()`（`PRAGMA wal_checkpoint(TRUNCATE)`）。含明文 API Key，别随手分享。`config.json` 含明文 API Key，同样别分享。恢复故意不做自动命令，按自动生成的 `备份说明.txt` 手动拷回。

---

## 8. 插件系统

插件目录与 exe 同级（`plugins_root` = 兄弟目录），每个插件一个自包含文件夹：

```
plugins/<id>/
├── plugin.json      # 清单：id / name / provides / runtime / tools[] / config_ui[]
├── server.py        # sidecar，暴露 OpenAI 兼容地址
├── setup.bat        # 环境引导（联网下载 embeddable Python 等）
└── README.md
```

核心行为：

- 启动时 `plugin.rs::scan` 扫描 `plugins/`，每个有效清单注册成一个 `plugin:<id>` provider，**不写主配置**，删目录即消失。
- 懒启动：`PluginHost::spawn_if_needed` 只有在首次请求时才拉起 sidecar；`ensure_plugin_ready` 轮询端口直到就绪或 90s 超时。
- 对外能力 = `provides` ∪ `config_ui[].capability`（`plugin.rs::declared_caps`），可以是空数组（纯工具插件）。
- 配置存回各自 `plugin.json`，设置页按 `config_ui` 通用渲染，即存即生效；服务运行中改了 model/mmproj/port/command/args 会自动停并重新拉起。
- `plugin:` 前缀的 provider 只在运行时存在，不落盘。

**端口契约（曾导致 90s 超时）**：`runtime.port` 只是"核心等待的端口"，不会自动传给 sidecar。`spawn_if_needed` 的注入规则：启动参数为空 → 默认 `-m {model} --port <port>`；有参数但缺端口 → 自动补 `--port <port>`；args 支持 `{model}` / `{port}` / `{mmproj}` 占位符。端口一律由清单声明、由这段逻辑注入，不要写死在 args 里。

**插件运行资源不入库**：`plugins/**/python_embeded/`、`plugins/**/searxng/`、`plugins/**/models/`、`*.gguf`、`*.bin` 已忽略，跑一次插件自带的 `setup.bat` 即可重建。插件自己写的源码要入库。

---

## 9. Agent 与工具

Agent = 模型自主调用工具（function calling）。Skill（`/命令`）是用户显式触发，两者共享「能力目录」概念。

**核心原则**：核心只负责「工具声明透传 + 调用路由」，不含任何具体工具实现。工具 = 插件工具 ∪ 内置工具，删插件目录即消失（内置工具随核心发布）。

### 9.1 主循环

`agent.rs::run_conversation`（约 1405 行）是唯一主循环：

```
send_message
  └─ 组装 messages（system_prompt + 历史 + 附件图片）
     └─ run_conversation
        ├─ agent.enabled ? (collect_tools(启用插件) ∪ builtin_tool_specs()) − disabled_tools
        │    → tools[] + route{name → provider_id}   【总开关关 → 空】
        └─ for _ in 0..max_rounds（agent.max_rounds，默认 6）
           ├─ stream_chat_with_tools → (text, calls)   【流式 emit chat://chunk】
           ├─ calls 为空 → return text
           ├─ push { role:assistant, content, tool_calls:[...] }
           ├─ 对每个 call：route → ensure_plugin_ready → run_tool
           │    → push { role:tool, tool_call_id, content }
           └─ 进入下一轮
```

`tool_choice` 取自 `agent.tool_choice`（默认 `auto`）：`auto` = 模型自决；`required` = 强制先调工具；`none` = 不给工具。决定权在模型，不是"优先调用工具"。

跑满 `max_rounds` 且末轮仍是 tool_calls 时，补一轮收尾总结（追加 user 消息，用 `chat_once` 不带 tools 再请求一次），任何路径都有文字收尾。

**只有对话模式走主循环**；绘图 / 视频模式是手动链路，直接调 `provider::generate_image` / `generate_video`。但对话模式下模型可自主调用内置工具 `generate_image` / `generate_video`，两条路径最终汇入同一实现（`do_generate_image` / `do_generate_video`），共用同一套能力槽、图床解析与事件推送。生效参数按**被调工具所属的模式**取，与当前对话模式无关。

### 9.2 工具清单

内置工具在 `tools.rs::builtin_tools()` 与 `file_io.rs` 注册，对模型而言与插件工具完全等价：

| 类别 | 工具 |
|---|---|
| 基础 | `get_datetime` / `calculator` / `think` |
| 会话检索 | `search_conversations` / `read_conversation` / `read_conversation_steps`（受「允许检索历史对话」开关控制，默认关闭） |
| 媒体 | `generate_image` / `generate_video` |
| 计划 | `create_plan` / `update_todo`（会话级状态，随 body 落库，每轮注入 system） |
| 子会话 | `spawn_session` / `check_session` / `message_to_session` / `cleanup_child_sessions`（深度上限 2、并发信号量 3、同签名熔断） |
| 知识库 | `kb_save` / `kb_search` / `kb_delete`（`knowledge.db` + `embed_texts` 走 `generate_embedding`） |
| 记忆 | `remember` / `list_memories` / `forget`（`memory.db`） |
| 文件 | `read_file` / `read_clipboard` / `glob` / `search_content` / `write_file` / `edit_file` |
| 系统内部 | `upload_image`——从 `builtin_tool_specs()` 过滤掉，模型不可见 |

新增内置工具要同步四处：`tools.rs` 注册 → `run_builtin` 分发 → `router.rs` 登记（`ALWAYS_TOOLS` 或某意图的 `tools`，没登记就不下发）→ 设置页工具列表。不需要暴露给模型的系统工具还要在 `builtin_tool_specs()` 里过滤。

**同名冲突**：内置优先。**默认开关**：内置工具默认开，插件工具随插件 enabled 默认开；都可在 `disabled_tools` 单独关。

**模型幻觉调用不存在的工具**（尤其本地小模型爱发 `web_search`）：`route` 里没有且 `has_builtin()` 为 false → 判为未知工具，**不执行**，直接回喂「未知工具：X。当前可用工具只有：…」，界面上以删除线弱化显示。这不是旧工具残留，是模型自己编的名字。

### 9.3 插件工具契约

sidecar 暴露 OpenAI 兼容地址 `http://127.0.0.1:{port}/v1`，实现：

```
POST /v1/tools/{name}         ← 有 /v1 前缀
请求体: { "arguments": <模型给的参数对象> }
响应体: { "content": "<字符串结果>" }
```

`run_tool` 拼的是 `{base_url}/tools/{name}`，而 `base_url` 末尾自带 `/v1`。服务端若只匹配 `/tools/`，所有工具调用都 404。核心只取 content 字符串；缺失或非字符串 → 「（工具无返回）」。

### 9.4 Skill 与 Agent 的关系

Skill 存在技能库 `<data_dir>/skills/<触发名>/SKILL.md`，用户用 `/trigger` 显式触发。Agent 开启且技能库非空时，技能清单（trigger + 说明）注入 system，模型可自主采用——采用前必须先调 `read_skill` 读全文（渐进式披露）。用户 `/trigger` 的显式触发仍在：小技能全量注入，大技能（>1500 字符或带参考文件）改发「先 read_skill」指令。

### 9.5 工具安全

**结果截断**：`agent.rs::truncate_tool_result` 在拿到结果后、回填前截断，保留头 70% + 尾 30% 并明示被截多少字符。逐工具可配 `tool_cfg["<source>/<name>"].max_result_chars`，0 = 不限，默认 12000。

**危险工具审批**：`default_requires_approval` 覆盖 `read_file` / `read_clipboard` / `write_file` / `edit_file` / `run_command` / `capture_screen`。流程：后端发 `tool://approve` 挂起等待（此时还没执行）→ 前端弹窗 → `approve_tool(id, ok)` → 收到 true 才执行。不回话、弹窗被关、超过 120 秒一律按拒绝。拒绝时回填给模型「用户拒绝执行工具 X。请不要重试…」。默认关闭，需在设置 → 工具里逐项勾选。

---

## 10. 图床

参考图生图 / 图生视频时，本地图片（data URL）需上传成公网可访问 URL——很多服务（尤其图生视频）只认 http(s) 链接。

**数据模型**：`AppConfig.image_hosts` 是图床列表，`params_chat` / `params_image` / `params_video` 各自持有 `image_host` 参数。取值三态：`null` = 走该模式默认；`''` = 显式不使用；`'host-xxx'` = 指定图床。各模式默认：对话与绘图不使用，视频使用首个 endpoint 非空的图床。

**类型**：`imgbb`（`api_key` 必填，`expiration` 可选）与 `custom`（`endpoint` 必填，可配 `file_field` / `url_path` / `auth_header`）。`auth_header` 留空 = `Authorization: Bearer <key>`，`header:NAME` 用请求头传，`query:NAME` 用查询参数传。已移除 `catbox` / `smms`。

**谁走图床**：`resolve_reference_images` 只对 `generate_image`（参考图）与 `generate_video`（参考图 + 首尾帧）上传；普通对话附件直接以 data URL 喂给模型。对 http(s) URL 原样透传、不重复上传。

**判据**：是否使用图床 = 有没有真的调用 `upload_image`。过程里有没有这一步就是事实本身，没有 `host_used` 之类的推断标志。

**`upload_image` 是系统级内置工具**：注册在 `tools.rs`，但从 `builtin_tool_specs()` 过滤掉（模型不可见——模型手里没有真实 URL，暴露只会诱导它编造）。由 `resolve_reference_images` 按需自动调用。不能直接经 `run_builtin` 分发（会形成 async 递归环），直接调 `tools::upload_image_tool`。

**预设**：内置 `src-tauri/src/presets/image_hosts.json`（`include_str!` 编进 exe）含 ImgBB / 兰空 Lsky Pro；用户级 `<data_dir>/image_hosts.presets.json` 改完重启生效，id 同名时外置覆盖内置。预设只是填表辅助，选中后生成普通 `ImageHostConfig`，不改存储结构。加载失败只记日志，不阻断启动。

**已知缺口**：聊天输入框不支持直接粘贴图片链接当参考图；custom 不支持非 multipart 提交、非 JSON URL 响应、额外必填字段、OAuth/HMAC 鉴权。

---

## 11. 便携版

`scripts/build_portable.cmd` 产出：

```
dist\QuickAI\
  quickai.exe
  run.bat          ← set "QUICKAI_HOME=%~dp0data" 然后 start quickai.exe
  data\            ← config.json / conversations.db / memory.db / knowledge.db / skills/ / prompts/
  plugins\         ← 可选，删掉即回到极简模式
```

数据根目录由 `QUICKAI_HOME` 决定，优先级最高；便携态下设置页的数据目录不可改（`portable_mode` 命令判断并灰掉目录选择），避免用户把数据指回 `%APPDATA%`。

---

## 12. 已知坑

按"改之前务必看完"的优先级排列。

### 12.1 环境类

| 坑 | 现象 | 解法 |
|---|---|---|
| pnpm 必须 hoisted | `Cannot find module '@tauri-apps/cli/tauri.js'` | Windows 建符号链接需管理员权限；`pnpm install --config.node-linker=hoisted` |
| cargo 不要配国内镜像 | `invalid argument: 'port'` | `~/.cargo/config.toml` 只保留 `[net] git-fetch-with-cli = true` / `retry = 5` |
| 批处理调用 .cmd 必须 `call` | 脚本执行到 `pnpm.cmd` 就停 | 一律写 `call pnpm.cmd ...` |
| `.cmd` / `.ps1` 必须纯 ASCII | 中文注释被当命令执行，刷出乱码报错 | `cmd.exe` 按当前 ANSI 代码页逐字节解码；中文说明写进 docs |
| PowerShell 读文本要指定编码 | 日志乱码 | `Get-Content -Encoding UTF8` |
| GitHub Release 下载慢 | curl 走 schannel 只有 12 KB/s | `Start-BitsTransfer` + `Complete-BitsTransfer` |

### 12.2 架构类

- **Tauri 同步命令会卡死 UI**：`#[tauri::command] fn` 在 UI 主线程执行，写盘、起进程、发 HTTP、等就绪一律写 `async fn`（跑在 tokio）。带 `State<'_>` 引用的 async 命令必须返回 `Result`。
- **窗口操作要在 capabilities 授权**：Tauri 2 把所有窗口操作纳入 ACL，`capabilities/default.json` 缺权限时 `invoke` 被前端静默拒绝，肉眼就是"点了没反应"。关键路径上可能未授权的 API 要加兜底（如 `isMaximized().catch(() => false)`）。`setAlwaysOnTop` 走自定义 Rust 命令，不受 ACL 限制。

### 12.3 窗口几何

尺寸与位置存 `config.json`，还原在 `lib.rs::setup`（延迟到窗口就绪后），保存在 `App.tsx::doGeoSave`。当前模型刻意保持简单：

1. 首次运行 **不做任何 `set_size`**，用 `tauri.conf.json` 的初始尺寸（470×660）。
2. 之后由 `doGeoSave` 用**目标值**写 `win_w/win_h`；`persist_geom`（Rust，关闭/隐藏时）只写 `win_x/win_y`，不写尺寸。
3. **尺寸一律用物理像素**，逻辑整数在分数缩放下不是"不动点"（175% 时存 902 → 渲染 903 → 再存 903 才稳定）。
4. **保存与设置同口径：内部（客户区）尺寸**。`set_size` 设的是 inner size，`outer_size()` 含边框阴影（实测大约 16×9），读 outer 存、inner 还原会每次累加差值。
5. **最小化时绝不记尺寸**：最小化触发 `onResized`，`innerSize()` 报 144×19，会被当成用户缩放写盘，**下次启动**只剩一条标题栏。`onResized` 与 `doGeoSave` 各判一次 `isMinimized()`，并加"小于 300×250 不写盘"兜底。
6. **哨兵坐标 `(-32000,-32000)`**：最小化/隐藏时 OS 回报这个屏幕外坐标，存盘并 `set_position` 会让窗口彻底消失。保存与还原都要拦截（`> -30000` 才生效）。
7. **折叠态尺寸不写盘**：只记在会话内 `miniSizeRef`，重启后回默认最小态（350×150）。
8. **启动不抖动**：窗口以 `visible:false` 创建，几何全在隐藏状态应用完，最后 `show()` 一次。
9. `onMoved` 时用已知目标值写盘，不读 OS 回值；`onResized` 才读 OS，且差 ≤2px 视为同一尺寸忽略。
10. 折叠时整份保存要用 `configRef.current` 做底稿，否则会用启动时的旧尺寸覆盖刚拉好的尺寸。

### 12.4 其他

- **端口冲突**：local-llm 17832、web-tool 17834、其内嵌 SearXNG 18080、voice-tool 17836、video-tool 17838；已废弃的 web-search 曾用 17833。
- **孤儿进程**：sidecar 是 quickai 的子进程，主进程被强杀后 sidecar 不回收，会挂在旧端口上。用 `Get-NetTCPConnection -State Listen` 看实际监听端口。
- **事件名改动要全仓搜**：例如 `media://result` 曾误以为没人发射而删掉监听，导致 Agent 模式不显示图片。

---

## 13. 已知问题

**构建后首次启动偶发丢配置（providers / 能力槽）**：很早之前的现象，操作不明，之后从未再触发，用户已决定挂起等复现，不再主动追查。

- 窗口尺寸丢失是**另一回事**，已单独定位修复（最小化尺寸被当用户缩放写盘，见 12.3），不要当同一线索。
- 排查入口：`%APPDATA%\com.quickai.app\quickai.log`。每次 load / save 都记一行，看 `load` 的 `providers=` 是 0 还是后面某条 `save[...]` 把它写成 0；出现 `load: 解析失败` 就去找 `.corrupt.<时间戳>.json` 抢救。
- 已保留的加固：`config_path` 取不到 `app_data_dir()` 直接报错（旧实现会退化到当前目录，可能是真凶）；保存时若本次把 `providers` 清空而磁盘上非空，先复制 `config.json.pre-empty-<时间戳>` 再写盘并告警；打包脚本改为先 `taskkill` 不带 `/F`、等 2 秒给防抖落盘留时间。

---

## 14. 常见修改指引

| 想改什么 | 改哪里 |
|---|---|
| 新增能力槽 | 四处：`AppConfig` 加字段 → `config::CAP_KEYS` 加名字 → `all_caps()` 加一项 → 前端 `ALL_CAPS` + `slotEditor(...)`。校验逻辑不用改 |
| 新增 Tauri 命令 | 实现文件加 `#[tauri::command]` → `lib.rs::generate_handler![]` 登记 → `api.ts` 加封装 → 跑 `check.cmd` |
| 新增内置工具 | `tools.rs` 注册 → `run_builtin` 分发 → `router.rs` 登记 → 设置页工具列表；系统工具再在 `builtin_tool_specs()` 过滤 |
| 新增插件工具 | 写 sidecar 实现 `POST /v1/tools/{name}` → `plugin.json` 的 `tools[]` 声明 → 放到 `plugins/<id>/` 后重扫 |
| 改窗口默认尺寸 / 标题 | `src-tauri/tauri.conf.json` |
| 改窗口几何保存 / 还原 | `lib.rs::persist_geom` + `setup` 还原 + `App.tsx::doGeoSave` / `onResized` / `toggleCollapse` |
| 改 Tauri 权限 | `src-tauri/capabilities/default.json` |
| 改插件 sidecar 端口 / 参数 | `plugin.rs::spawn_if_needed`（端口注入、占位符） |
| 改 `/` 命令与 `@` 引用 | `src/lib/commands.ts`；新增用户技能只需往技能库加一条，`allCommands` 自动合并 |
| 改历史检索 | 先读 `db.rs` 顶部注释（为什么是 LIKE 而非 FTS5），再看 `tools.rs` 的 `BuiltinCtx` 检索实现 |
| 改会话压缩 | `lib.rs::maybe_compress`（阈值 `MAX_TURNS` / `KEEP_RECENT`）+ `build_prior` 的摘要注入 |
| 加 / 改图床预设 | 内置 `src-tauri/src/presets/image_hosts.json`（要重新构建）；用户级 `<data_dir>/image_hosts.presets.json`（重启生效，id 同名覆盖内置） |
| 改数据目录优先级 | `config.rs::home_override` + `db.rs::data_dir` |
| 打便携版 | `scripts/build_portable.cmd` |

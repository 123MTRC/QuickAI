# QuickAI 开发文档

轻量便携的 AI 助手。核心原则：**工具只提供能力，不提供模型**——一切模型要么通过 API 接入，要么指向本地推理服务。

---

## 1. 项目定位

| 维度 | 设计 |
|---|---|
| 形态 | pot-desktop 式：全局快捷键唤起小窗口、秒开、托盘常驻 |
| 窗口样式 | 参考 `ref/chatless`（暗色、紧凑） |
| 技术栈 | Tauri 2（Rust）+ Vite + React 19 + TypeScript |
| 核心理念 | 所有 AI 能力统一抽象成 `base_url + api_key + model` 三元组 |
| 协议 | 自有代码，未引入任何 GPL/AGPL 代码 |

**关键设计**：任何 OpenAI 兼容服务都只是"一个服务端点"。本地 Ollama（`http://localhost:11434/v1`）与 DeepSeek 在代码里没有区别，只是 `base_url` 不同。

---

## 2. 新电脑环境搭建（从零开始）

### 2.1 必需工具

| 工具 | 版本 | 安装方式 |
|---|---|---|
| Git | 2.55+ | `winget install --id Git.Git -e` |
| Node.js | 24.x | `winget install --id OpenJS.NodeJS.LTS -e` |
| Rust | 1.98+ | 官网 `rustup-init.exe`，或用清华镜像 `RUSTUP_DIST_SERVER=https://mirrors.tuna.tsinghua.edu.cn/rustup` |
| MSVC 生成工具 | 14.44+ | VS Build Tools，勾选「C++ 桌面开发」+ Windows SDK（**必需**，否则 Rust 无法链接） |
| pnpm | 10.10.0 | `npm install -g pnpm@10.10.0 --prefix <可写目录>` |
| WebView2 | - | Win11 自带 |

### 2.2 搭建步骤

```powershell
# 1. 克隆项目
git clone <repo> assistant
cd assistant

# 2. 安装前端依赖（注意 hoisted 参数，见 §7.1）
pnpm install --config.node-linker=hoisted

# 3. 开发模式（会启动 Vite dev server + 窗口）
pnpm tauri dev

# 4. 构建（产出 exe，不打安装包）
pnpm tauri build --no-bundle
# 产物：src-tauri/target/release/quickai.exe
```

### 2.3 图标

`src-tauri/icons/` 需要 `32x32.png`、`128x128.png`、`128x128@2x.png`、`icon.ico`。
缺失会导致构建失败。生成脚本见 `scripts/gen-icons.ps1`（PowerShell + System.Drawing）。

---

## 3. 目录结构

> 截至本次整理：Rust 8266 行 / 前端（TS+TSX+CSS）8460 行，共约 1.67 万行。

```
assistant/
├── index.html
├── package.json / vite.config.ts / tsconfig.json
├── build.cmd                   # 简单入口：tauri build --no-bundle 并启动
├── scripts/                    # 已收进项目的脚本
│   ├── build_run.cmd           # vite build + tauri build + 启动 exe
│   ├── build_portable.cmd      # ★ 便携版打包：产出 dist/QuickAI/{quickai.exe, run.bat, data/, plugins/}
│   ├── install2.cmd            # pnpm 安装（npmmirror 源，含 hoisted 参数）
│   └── gen-icons.ps1           # 生成 src-tauri/icons/ 所需图标
├── docs/                       # 文档（入口是 DEVELOPMENT.md）
├── plugins/                    # 与 exe 同级（plugins_root = 兄弟目录），见 §8.1
├── src/                        # 前端（React 19 + TS）
│   ├── main.tsx
│   ├── App.tsx                 # 视图切换、窗口几何保存、折叠小窗
│   ├── styles.css              # 全部样式（未用 Tailwind，保持精简）
│   ├── utils.ts
│   ├── lib/
│   │   ├── api.ts              # ★ 前后端接口层：类型定义 + invoke 封装
│   │   ├── commands.ts         # ★ 锚点指令：/ 命令派发 + @ 引用解析
│   │   ├── notify.ts / useInlineEdit.ts
│   └── components/
│       ├── ChatView.tsx        # 聊天 + 模式切换（对话/绘画/视频）+ 附件 + 过程渲染
│       ├── ConversationPanel.tsx # 侧边栏三页：会话 / 提示词 / 技能（含技能包导入）
│       ├── SettingsView.tsx    # 统一配置页：服务/图床/工具/存储
│       ├── FloatSidebarToggle.tsx / Field.tsx / icons.tsx
└── src-tauri/                  # 后端（Rust）
    ├── Cargo.toml
    ├── tauri.conf.json         # 窗口初始尺寸、identifier、构建命令
    ├── capabilities/default.json  # Tauri 2 权限声明（缺权限＝静默失效，见 §7.12）
    ├── icons/
    └── src/
        ├── main.rs             # 入口（仅 5 行，转调 lib::run）
        ├── lib.rs              # ★ 命令注册、快捷键、托盘、窗口几何（600 行）
        ├── agent.rs            # ★ Agent 主循环与工具逻辑（工具下发/执行/截断/审批）
        ├── chat.rs             # ★ 上下文构造、会话内压缩、send_message / regenerate_chat
        ├── commands_app.rs     # 配置 / 插件 / 数据目录 / 备份 / 技能 / 提示词（20 个命令）
        ├── commands_media.rs   # 能力槽解析、参考图与图床、生图与生视频
        ├── commands_conv.rs    # 会话与轮次的读写（Turn 三层体块的四个写入入口）
        ├── commands_agent.rs   # list_tools / set_tool_config / approve_tool
        ├── events.rs           # 三个 emit_* 封装
        ├── windowing.rs        # 显隐 / 几何持久化 / 快捷键 / 常驻外扩 / 置顶
        │                       #   ↑ 以上 8 个于 2026-10-14 从 lib.rs 拆出，
        │                       #     计划与踩坑见 docs/巨石文件拆分计划.md
        ├── config.rs           # ★ 配置模型 + 读写 + 能力槽 + 工具上限
        ├── provider.rs         # ★ 模型调用（流式/工具）、生图、生视频、图床上传
        ├── store.rs            # ★ 会话 Turn 三层体块、落库、迁移、导出 Markdown
        ├── db.rs               # ★ SQLite 连接与 schema、数据目录解析
        ├── library.rs          # ★ 技能 / 提示词按条目分文件存储
        ├── skill_io.rs         # 技能包导入（压缩包/文件）
        ├── tools.rs            # ★ 工具注册表 + 内置工具实现
        ├── plugin.rs           # ★ 插件宿主：发现、拉起、状态、工具路由
        └── persist.rs          # 轻量持久化辅助
```

---

## 4. 架构

### 4.1 数据流

```
用户输入 → ChatView
         → invoke("send_message", { text, attachments })
         → lib.rs 读取 config，挑出能力槽对应的 provider
         → provider.rs 发 HTTP（流式 SSE）
         → 每收到一段 emit("chat://chunk")
         → 前端 onChunk 追加到消息 → 渲染
         → 结束 emit("chat://done")
```

### 4.2 为什么 HTTP 请求放在 Rust 侧而不是前端

- 绕过 WebView 的 CORS 限制
- API Key 不暴露给前端
- 不受浏览器同源策略影响

### 4.3 Tauri 命令一览

| 命令 | 参数 | 作用 |
|---|---|---|
| `get_config` | - | 读取配置 |
| `save_config` | `cfg` | 保存配置（快捷键变化时自动重注册） |
| `send_message` | `conversationId`, `turnId`, `text`, `attachments?` | 流式对话（第 1 层需先用 `create_turn` 建好）；有附件时自动改用 vision 槽 |
| `set_hotkey` | `hotkey` | 注册/更换全局快捷键 |
| `clear_history` | - | 清空内存中的对话历史 |
| `list_models` | `baseUrl`, `apiKey` | **测试连通性 + 拉取模型列表** |
| `generate_image` | `prompt`, `size?` | 图片生成 |
| `generate_video` | `prompt` | 视频生成 |
| `list_conversations` | - | 列出全部会话（含完整轮次记录） |
| `create_conversation` | `title?`, `systemPrompt?` | 新建会话 |
| `update_conversation` | `id`, `title?`, `systemPrompt?` | 改标题 / 系统提示词 |
| `delete_conversation` | `id` | 删除会话 |
| `clear_conversation` | `id` | **切断上下文**：写 `context_cleared_at`，记录本身保留 |
| `create_turn` | `conversationId`, `mode`, `text`, `images?`, `params?` | 开一轮（写第 1 层），返回 `turnId` |
| `append_step` | `conversationId`, `turnId`, `step` | 写第 2 层过程步骤（每阶段一行） |
| `add_out` | `conversationId`, `turnId`, `out` | 写第 3 层产出 |
| `finalize_turn` | `conversationId`, `turnId`, `totalMs` | 收尾：写本轮过程总耗时 |
| `reset_turn` | `conversationId`, `turnId` | 重新生成前清空第 2、3 层（保留第 1 层） |
| `regenerate_chat` | `conversationId` | 重置最后一轮并重跑 |
| `plugin_status` | - | 查所有插件运行/就绪状态（**async**，返回 `Result`） |
| `save_plugin_config` | `providerId`, `patch` | 写回插件自己的 `plugin.json`（**async**，内容未变则跳过写盘）；若 `patch.model` 非空，自动把该插件挂到「对话」槽（配了 mmproj 时一并挂「视觉」槽）；**若服务正在运行且 model/mmproj/port/command/args 变化，自动停止并重新拉起 sidecar**（换模型/投影必须重启进程） |
| `start_plugin` | `providerId`, `model?` | 按需拉起 sidecar，等端口就绪（**async**，带 90s 超时） |
| `stop_plugin` | `providerId` | 杀掉 sidecar（**async**） |
| `restart_plugin` | `providerId` | 先停后起（**async**） |
| `rescan_plugins` | - | 重新扫描插件目录（**async**） |
| `list_plugin_models` | `providerId` | 列出 `plugins/<id>/models/*.gguf`（**sync**，只读目录，快） |
| `open_log_window` / `open_log_externally` | `providerId?` | 打开 sidecar 日志（**async**） |
| `list_tools` | - | 列出全部工具（内置 + 插件声明）及其运行参数声明；设置页据此渲染并单独开关 |
| `set_tool_config` | `key`, `patch` | 写工具运行参数（超时/连接超时/重试），key 形如 `builtin/generate_video` |
| `list_skills` / `save_skills` | `list?` | 技能库读写（§8.1 之外的 Content，按条目分文件） |
| `list_prompts` / `save_prompts` | `list?` | 提示词模板库读写 |
| `import_skill_files` | `paths` | 技能包导入（位于 `skill_io.rs`，但注册在主 handler 里） |
| `set_data_dir` | `dir?` | 搬内容库目录（连同 db + skills + prompts），**无需重启** |
| `export_conversations` | `dir` | 全部对话导出 Markdown，见 §13.10 |
| `create_backup` | `dir` | **一键备份**：把 conversations.db + config.json + skills/ + prompts/ 原样拷到 `<dir>/quickai-backup-<时间戳>/`，返回实际路径，见 §13.12 |
| `approve_tool` | `id`, `ok` | 答复一次工具审批请求（见 §15）。允许 / 拒绝；不回话时后端 120 秒后按拒绝处理 |
| `set_conversation_panel` | `open` | 侧边栏常驻时把主窗口宽度外扩 300（幂等） |
| `set_always_on_top` | `on` | 自定义 Rust 命令形式的置顶（**不走窗口 ACL**，无需授权） |
| `set_dialog_open` | `open` | 原生文件对话框打开期间抑制"失焦自动隐藏" |
| `hide_window` | - | 主动隐藏到托盘 |
| `portable_mode` | - | 是否便携版：即 `QUICKAI_HOME` 是否被设置 |

> 约定：`plugin:` 前缀的 provider 由插件目录决定，**不写进主配置**，删掉插件目录即消失。
>
> 命令总数 **44** 个，唯一登记处是 `lib.rs::run` 的 `generate_handler!`——
> **加了命令忘了登记不会报错，只会在前端表现为 "command not found"**。
>
> 因此 `scripts\check_commands.ps1` 会比对两份名单（源码里的 `#[tauri::command]`
> vs 登记表里的条目），有出入就报错退出；它已挂进 `scripts\check.cmd` 的第一步，
> **每次跑校验都会自动查一遍**，不用靠人记。
>
> 会话/轮次写入一律走 §13 的四个入口。**已移除**的旧命令：`append_message`、`insert_process_after_last_user`、`drop_last_message`（扁平消息模型时代的产物）。

### 4.4 前端事件

| 事件 | 载荷 | 说明 |
|---|---|---|
| `chat://chunk` | string | 流式增量文本 |
| `chat://error` | string | 错误信息 |
| `chat://done` | - | 本次回复结束 |
| `chat://usage` | `{prompt_tokens, completion_tokens, total_tokens, elapsed_ms}` | 一轮累计用量与耗时 |
| `step://event` | `{phase, name, source, ...}` | **统一的过程步骤事件**（原 `chat://tool` 与 `gen://step` 已合并为此一条，用 `source` 区分 `agent` / `manual`）。`upload_image` 也走此通道 |
| `chat://media` | `MediaResult` | **Agent 生图工具的产出**（由 `tools.rs::generate_image_tool` 发射，不是 `lib.rs`） |
| `tool://approve` | `{id, name, arguments}` | **危险工具审批请求**：后端在**真正执行之前**发出并等待回话；前端弹窗，用 `approve_tool` 答复。见 §15 |
| `video://progress` | string | 视频生成进度文案 |
| `video://result` | `MediaResult` | 视频产出（手动视频模式） |

> **已移除**：`gen://step` 的 `uploaded` 阶段与 `host_used` / `resolved` 字段。
> 图床上传已独立为内置工具 `upload_image`（见 §12.7）——**过程里有没有这一步就是"有没有用图床"**，
> 不再靠 `host_used` 之类的标志推断。
>
> **事件顺序有讲究**：产出类事件（`video://result`）会触发前端收尾并清空当前轮次 id，
> 必须排在过程步骤事件**之后**发射，否则 `done` 会丢失（见 §14.1）。

---

## 5. 配置模型

配置文件位置：`%APPDATA%\com.quickai.app\config.json`
（Windows；Tauri 按 `identifier` 生成，做便携版时会用启动脚本重定向）

```jsonc
{
  "providers": [
    {
      "id": "p_xxx",
      "name": "DeepSeek",
      "base_url": "https://api.deepseek.com/v1",
      "api_key": "sk-...",
      "capabilities": ["chat", "vision", "image", "video", "embedding"]
    }
  ],
  "chat":      { "provider_id": "p_xxx", "model": "deepseek-chat" },
  "vision":    null,   // 发图片时用，未配置则回退到 chat
  "image":     null,   // 绘画
  "video":     null,   // 视频
  "embedding": null,   // 向量，为知识库预留，目前未使用
  "system_prompt": "",
  "hotkey": "Alt+Space"
}
```

> ⚠️ `AppConfig` 加了 `#[serde(default)]`。**新增字段时务必保留这个属性**，否则旧配置文件反序列化会失败并被静默重置。

> 窗口几何另存 `win_x` / `win_y` / `win_w` / `win_h`；其中 **`win_w/win_h` 单位是物理像素**，且只在"展开（主窗口）"时写入（折叠态不写盘）。完整规则见 §7.11。

> `providers[].capabilities` 是服务的**能力标签**（`chat/vision/image/video/embedding`），能力分配里"选服务"的下拉按它过滤。因此有两处联动必须保持：① 在「服务配置」里点模型名填入时，除写能力槽外还要给该服务补上对应能力（编辑态/新增态同步 `editing` 与列表，见 `SettingsView.tsx::fillSlot`）；② 删除服务时要清掉所有能力里引用它的槽位，否则留下悬空槽（`SettingsView.tsx::removeProvider`）。插件服务的能力由插件自己声明（`provides` ∪ `config_ui[].capability`）、运行时注入、不写进主配置，不参与这套联动（详见 §8.2 末尾）。

**首次启动（没有任何配置 / 配置被重置时）的默认值** —— 定义在 `config.rs::impl Default for AppConfig`：

| 项 | 默认值 | 说明 |
|---|---|---|
| `providers` | 空 | 没有任何服务，需到设置页添加 |
| `chat` / `vision` / `image` / `video` / `embedding` | 空槽 | 能力分配初始为空 |
| `hotkey` | `Alt+Space` | 全局唤起快捷键 |
| `auto_hide_on_blur` | `false` | 失焦不自动隐藏 |
| `always_on_top` | `false` | 不置顶 |
| **`pinned`** | **`false`** | **侧边栏默认「非常驻」**：只由 ☰ 临时弹出/收回，主窗口也不外扩 300 |
| `win_x` / `win_y` / `win_w` / `win_h` | `None` | 窗口用 `tauri.conf.json` 的初始尺寸（470×660）并居中；用户调整后才记录 |
| `sidebar_w` | `None` | 侧边栏宽度用默认 300 |
| `collapsed` | `false` | 启动一律是主窗口形态（忽略上次关闭时的折叠状态） |

### 能力 → 接口映射

| 能力 | HTTP 端点 | 实现位置 |
|---|---|---|
| chat | `POST /chat/completions`（stream=true） | `provider.rs::stream_chat` |
| vision | 同上，content 用数组带 `image_url` | `lib.rs::send_message` |
| image | `POST /images/generations` | `provider.rs::generate_image` |
| video | `POST /video/generations`，失败再试 `/videos/generations` | `provider.rs::generate_video` |
| embedding | 未实现（预留） | - |

### 视频生成的三种模式（agnes 约定，见 `docs/agens.txt`）

| 模式 | 触发条件 | 请求字段 |
|---|---|---|
| `text` 文生视频 | 无参考图、无首尾帧 | — |
| `reference` 参考图 | 传了 `images` | `images: string[]`（公网 URL，agnes ≤5 张） |
| `keyframe` 首尾帧 | 传了 `first_frame` / `last_frame` 任一 | 两个字段各是一个 URL 字符串，**至少提供一个** |

关键约束与实现约定：
- 三种模式**媒体字段互斥**（keyframe 禁 `images`/`audios`；reference 禁 `first_frame`/`last_frame`），混传会被服务端 400 拒绝。
- `mode` **由后端统一判定并设置**（`provider.rs::generate_video`），前端不再写死（曾固定 `mode:'text'`，已改）。
- 所有媒体 URL 必须公网可访问 → 本地图走图床；**首尾帧也走同一条上传链路**（`resolve_reference_images`）。
- 界面：视频模式下有「智能参考 / 首尾帧」两个模式切换——
  - **智能参考**：无图=文生，有图=参考（与改造前行为一致）
  - **首尾帧**：才出现「首帧」「尾帧」两个独立槽位（各 0/1 张，至少 1 张）；其它一切保持原样
- **首尾帧支持粘贴上传**：在 `keyframe` 模式下，从输入框粘贴剪贴板图片（`onPaste`）会优先填入槽位，而非走普通参考图列表（两者互斥，否则会被后端 400 拒绝）。填充规则：首帧优先 → 次填尾帧 → 都满则替换首帧（贴合"多数只用首帧"的习惯）。`firstFrame/lastFrame` 用同步 `ref` 判断下一个空槽位，`readImageFile` 与 `onPaste` 统一走 `fileToDataUrl` 辅助函数。
- 校验：首尾帧模式未提供任何一帧时前端直接拦截，不浪费请求额度。
- 其它厂商字段名可能不同，可用能力槽的「附加参数」覆盖。

---

## 6. 常用开发命令

```powershell
# 日常直接用脚本，不必手配 PATH（脚本会自动探测工具链，见下）
pnpm build          # 只编译前端（约 1 秒）
pnpm tauri dev      # 开发模式，改前端热更新
pnpm tauri build --no-bundle   # 产出 exe（增量约 40 秒）
```

> 构建前先关掉正在运行的应用，否则 exe 被占用会导致链接失败。

**已收进项目的脚本（`scripts/`）——全部用相对路径，换电脑 / 换盘符都不用改**：

| 脚本 | 用途 |
|---|---|
| `_env.cmd` | **公共环境准备**：被其它脚本 `call` 进来，负责定位项目根（`PROJ`）并把可用工具链追加进 PATH。**不含任何绝对路径** |
| `build_run.cmd` | 主力入口：vite build + tauri build --no-bundle + 启动 exe |
| `build_portable.cmd` | 便携版打包（见 §8.3） |
| `check.cmd` | **本地一键校验**（约 20 秒）：① `check_commands.ps1` 比对命令登记 ② `pnpm build` ③ `cargo check`。升级依赖后、换机器后、隔一阵回来时先跑它 |
| `check_commands.ps1` | 比对"定义了的命令"与"登记了的命令"，发现漏登记/残留即以非零码退出（见 §4.3） |
| `test.cmd` | **跑测试**：`vitest run`（前端）+ `cargo test --lib`（后端）。目前覆盖锚点解析、步骤合并、工具上限三组纯函数，见 §16 |
| （单独跑类型检查） | `npx tsc --noEmit` —— **2026-10-14 起为 0 错误**。vite build 不做类型检查，所以这条要单独跑才作数 |
| `install2.cmd` | pnpm 安装（npmmirror 源，含 hoisted 参数） |
| `gen-icons.ps1` | 生成 `src-tauri/icons/` 所需图标（PowerShell + System.Drawing） |

`_env.cmd` 的探测顺序（**存在才追加，缺什么就在终端里明说**，不会让你去看一堆莫名的报错）：

1. 项目根 `PROJ` = 脚本所在目录的上一级；
2. 可选的自带工具目录：项目同级 `.tools`、项目内 `.tools`（旧电脑的用法，见 §7.6）；
3. `%ProgramFiles%\nodejs`；
4. cargo：优先 `CARGO_HOME\bin`，其次 `%USERPROFILE%\.cargo\bin`；
5. 自检 `pnpm` / `node` 是否在 PATH 里。

> 若你的工具装在别处，不要改脚本——把那个目录加进系统 PATH，或直接设 `CARGO_HOME` 即可。

---

## 7. 已踩过的坑（重要，换电脑时会再遇到）

### 7.1 pnpm 必须用 hoisted 模式

**现象**：`Cannot find module '@tauri-apps/cli/tauri.js'`，或 `unknown error, open ...\package.json`。

**原因**：Windows 创建**文件符号链接需要管理员权限**（实测：symlink 失败、junction 成功、开发者模式默认关闭）。pnpm 默认的 isolated 模式依赖符号链接。

**解决**：
```powershell
pnpm install --config.node-linker=hoisted
```
hoisted 模式把依赖平铺到 `node_modules` 根目录，不依赖符号链接。

### 7.2 后台长任务要用 WMI 启动

**现象**：`Start-Process` 启动的构建任务，命令返回后子进程被一起杀掉。

**解决**：用 WMI 创建脱离进程树的进程：
```powershell
Invoke-CimMethod -ClassName Win32_Process -MethodName Create `
  -Arguments @{CommandLine='cmd.exe /c path\to\build.cmd'}
```

### 7.3 批处理里调用 .cmd 必须加 `call`

**现象**：脚本执行到 `pnpm.cmd` 就停了，后面的命令全部不执行。

**原因**：批处理中直接写另一个 `.bat/.cmd` 会**转移控制权且不返回**。

**解决**：一律写 `call pnpm.cmd ...`。

### 7.4 cargo 不要用国内 crates.io 镜像

**现象**：`invalid argument: 'port'; class=Invalid (3)`，无论换清华还是 rsproxy 都一样。

**原因**：镜像替换 + sparse index 在某些环境下冲突。

**解决**：`~/.cargo/config.toml` 里**只保留**：
```toml
[net]
git-fetch-with-cli = true
retry = 5
```
官方 `index.crates.io` 实测可用（索引更新约 20 秒）。`git-fetch-with-cli` 让 git 依赖走 git CLI，比内置 libgit2 快很多。

### 7.5 git 依赖 / 子模块要单独拉取

如果项目引入了 submodule，clone 时要用 `--recurse-submodules`，否则 `cargo metadata` 会找不到 `[patch]` 指向的清单而卡死（曾卡 17 分钟）。

### 7.6 中文用户名路径

**历史环境**用户名含中文（`C:\Users\程`）：npm 全局安装会失败（EPERM），所以 pnpm 当时装到了
**项目同级的 `.tools` 目录**，每次都要手动加进 PATH——这也是早期脚本里写满绝对路径的由来。

现在不需要了：`scripts/_env.cmd` 会**按存在性**探测工具链（见 §6），存在才追加 PATH，
不存在就跳过。换到英文用户名的机器上、或 pnpm 装在默认位置时，脚本一样能跑。

> 排查思路保留：如果你的机器上 `pnpm` 不在 PATH 且不在 `.tools` 里，脚本会明确报
> 「找不到 pnpm」，而不是让你面对一串看不懂的构建错误。

### 7.7 PowerShell 读取文本要指定编码

`Get-Content` 不带 `-Encoding UTF8` 读日志会出现乱码或被工具拦截。

### 7.8 GitHub Release 下载慢

直连 `curl` 走 schannel 可能极慢（12 KB/s）。实测 **BITS 直连 GitHub 很快**（109 MB / 45 秒）：
```powershell
Start-BitsTransfer -Source <url> -Destination <file> -Asynchronous
# 完成后必须 Complete-BitsTransfer 才会落盘
Get-BitsTransfer | Complete-BitsTransfer
```

### 7.9 Tauri 同步命令会卡死 UI（主线程被占用）

**现象**：点「停止」「保存」「重新扫描」时界面整块冻住、点不动；后台启动 sidecar 期间整个 app 不响应。

**原因**：Tauri 的 `#[tauri::command] fn`（同步）在 **UI 主线程**上执行，任何耗时操作（`std::fs::write` 文件写入，杀进程，反查端口的 `netstat`，`ensure_plugin_ready` 里 300ms 一次的轮询）都会把主线程堵死，界面表现为卡顿/假死。

**规则**：
- 所有会写盘、起进程、发 HTTP、等就绪的命令一律写成 `async fn`，它们跑在 tokio 运行时，不阻塞主线程。
- 带引用参数（如 `State<'_, AppState>`）的 async 命令**必须返回 `Result`**，否则编译报错 `AsyncCommandMustReturnResult`（纯内存、无引用的 async 命令可返回任意类型）。
- 前端对这种"稍慢"的操作应加 `busy` 态（如按钮显示「处理中…」并 `disabled`），否则按钮点了没反应更像卡死。

### 7.10 插件 sidecar 的端口/参数契约（曾导致启动 90s 超时）

**现象**：点「启动本地服务」一直等到 90 秒超时；sidecar 日志却写着 `listening on http://127.0.0.1:8080`，而 `plugin.json` 声明的是 `port: 17832`。

**原因**：`plugin.json` 里的 `runtime.port` 只是"核心等待连接的端口"，**并不会自动传给 sidecar**。当 `runtime.args` 为空（或没写 `--port`）时，sidecar 用自己默认端口（llama-server 默认 8080），于是核心永远连不上声明的端口 → 必超时。同理 `-m {model}` 没传时，llama-server 起在 router mode、**不加载任何模型**（日志 `no models found`），聊天会失败。

**规则**（见 `plugin.rs::spawn_if_needed`）：
- 启动参数为空 → 给默认参数 `-m {model} --port <port>`；
- 有参数但缺端口 → 自动补 `--port <port>`；
- args 支持 `{model}`（模型文件路径）和 `{port}`（声明端口）占位符替换。
- 改了端口但想立即生效，记得 `restart`；仅 `stop` 后 `start` 也会重新注入。

**连带问题**：核心启动时若端口被占用会自动把 `port` 改成别的（避让），但旧参数里若硬编码了 `--port` 则又会脱节——所以端口一律由清单声明、由上面的逻辑注入，不要写死在 args 里。

**孤儿进程**：sidecar 是当前 quickai 的子进程；若 quickai 被强杀（如构建脚本 `taskkill /F`），sidecar 不会被回收，会一直挂在旧端口上（且新 quickai 不认识它，点「停止」也管不到）。排查思路：用 `Get-NetTCPConnection -State Listen` 看实际监听端口，对照 `plugin.json` 的声明端口。

### 7.11 窗口几何持久化（尺寸漂移 / 启动抖动 / 窗口"消失"）

窗口尺寸与位置存在 `config.json`，**还原**在 `lib.rs::setup`（延迟到窗口就绪后），**保存**在 `App.tsx::doGeoSave`。这块踩过一整轮坑，改之前务必看完。

**先记住当前采用的模型（刻意保持简单，不做任何"尺寸是否合理"的猜测判断）**：
- **首次运行**：配置里没有尺寸 → **不做任何 `set_size`**，窗口用 `tauri.conf.json` 里的初始尺寸（470×660 逻辑）。
- **之后**：用户在前端真实调整（缩放/移动）时，由 `doGeoSave` 用**目标值**写入 `win_w/win_h`；下次启动按它还原。
- **位置**：`persist_geom`（Rust，关闭/隐藏时）只写 `win_x/win_y`，**不写尺寸**。

规则：

1. **尺寸单位一律用物理像素。** `set_size(LogicalSize(W))` 实际是 `round(W×缩放)`，读回再 `/缩放` 取整**不等于 W**——分数缩放下逻辑整数不是"不动点"（如 175% 时存 902 → 渲染 903 → 再存 903 才稳定），表现为"一缩放、重启就变大一点"。故用 `PhysicalSize` 存取，精确闭环。
2. **保存与设置必须用同一口径：内部（客户区）尺寸。** **`set_size` 设置的是 inner size**（Tauri 文档原文：`Resizes the window with a new inner size`），而 `outer_size()` 还包含窗口边框/阴影（实测比内部大约大 16×9）。**若读 `outerSize()` 保存、`set_size()` 还原，每次"缩放→重启"都会把这个固定差值累加一次**，正是"尺寸莫名变大"的真正根因。⇒ `doGeoSave` 与 `onResized` 一律读 **`innerSize()`**。
3. **移动时不要用 OS 读回值存盘。** `onMoved` 触发时尺寸其实没变，必须用已知目标值（`mainSizeRef` / `miniSizeRef`）写盘；否则无边框窗的边框差会让每次移动都把尺寸写大一点。`onResized`（真实缩放）才读 OS。
4. **`onResized` 要区分"自己的 set_size 落定"与"真实拖拽缩放"**：读回的内部尺寸与当前目标差 ≤2px 视为同一尺寸、直接忽略；明显偏离才落盘。
5. **折叠态（小窗）尺寸不写盘**：只记在会话内 `miniSizeRef`——重启后首次折叠回到默认最小态（350×150），会话内拉伸后记住并沿用。
6. **折叠时的整份保存会用旧 config 覆盖新尺寸。** `toggleCollapse` 会 `saveConfig({...config, collapsed})`，而 `config` 是渲染时捕获的旧对象；若 `doGeoSave` 没同步更新内存/React 状态，就会用**启动时**的 `win_w/win_h` 把刚拉好的尺寸覆盖回去（现象：拉主窗 → 折叠 → 以小窗退出 → 重启尺寸不对）。故 `doGeoSave` 必须同时更新 `configRef` 与 `setConfig`，`toggleCollapse` 用 `configRef.current`。
7. **`persist_geom` 不再写尺寸，也不做"当前尺寸兜底写入"。** 曾经的兜底会在窗口尚未还原、甚至还未显示时把当时的尺寸写死（正是"首次启动只剩标题框"的成因）。现在尺寸只由前端在用户真实调整时写入。
8. **哨兵坐标 `(-32000,-32000)`**：窗口被最小化/隐藏时 OS 会回报这个屏幕外坐标，存盘并在下次启动 `set_position` 会让窗口**彻底消失**（进程还在、窗口找不到）。保存与还原都要拦截（`> -30000` 才生效）。
9. **启动不抖动**：窗口以 `visible:false` 创建，几何（min_size / 尺寸 / 位置）全部在**隐藏状态**下应用完，最后 `show()` 一次。在可见状态下分步设置会看到逐次跳变。
10. **最大化时不记尺寸**（屏幕尺寸不是用户的窗口尺寸）；判定用 `win.isMaximized()`，并加 `.catch(() => false)` 兜底——这个 API 若未授权会抛错，进而中断整个几何保存。
11. **最小化时也绝不记尺寸**（2026-10-12 补，这是"首次启动只剩一条标题栏"的真正根因）。最小化会触发 `onResized`，此时 `innerSize()` 报的是**最小化后的尺寸（实测 144×19，外部 160×28）**，与记住的目标相差远超 2px，会被当成"用户真实缩放"写盘；本次窗口在任务栏看不出异常，**下次启动**才还原成 144×19。挡法：`onResized` 入口与 `doGeoSave` 各判一次 `win.isMinimized()`，并加"小于 300×250 视为异常值不写盘"的兜底；读取侧（`lib.rs::setup`）同样拒绝还原过小的尺寸。

> ⚠️ 曾短暂引入过"闭环校正 + 偏差是否可信的阈值判断"，**已移除**：它依赖猜测、并把冷启动时未生效的测量值套进差值，反而把窗口压成一条标题栏。现在改为"口径一致（inner）+ 初始默认尺寸"的确定模型。
>
> ⚠️ 还原那段也不再靠"show() 后再补一次 `set_size`"赌运气，而是**量测 + 重试**：
> 最多 10 次（间隔 60ms）直到 `innerSize` 与物理目标差 ≤2px，并把量到的内外尺寸、缩放、
> 最终结果写进 `quickai.log`；启动 1 秒后再复量一次，用来区分"Rust 还原没生效"与
> "前端事后又改了尺寸"（两者修法完全不同）。

相关代码：`lib.rs::persist_geom`、`lib.rs::setup` 的几何还原、`App.tsx` 的 `doGeoSave` / `scheduleGeoSave` / `onResized` / `toggleCollapse`。

### 7.12 Tauri 2 的窗口操作必须在 capabilities 里授权（"点了没反应"类问题）

**现象**：点「最大化」毫无反应——不报错、无提示；而最小化/关闭/置顶都正常。

**原因**：Tauri 2 把所有窗口操作纳入 ACL。`src-tauri/capabilities/default.json` 只列了当时用到的权限，**最大化相关一个都没有**（只有 `allow-minimize`），于是 `invoke` 被前端 ACL 直接拒绝 → Promise reject → 被 `catch` 里的 `console.error` 静默吞掉，肉眼就是"点了没反应"。

**规则**：
- 新增任何窗口 API 调用（`maximize` / `unmaximize` / `toggleMaximize` / `isMaximized` / 前端版 `setAlwaysOnTop` / `setResizable` …），都要在 `capabilities/default.json` 补对应 `core:window:allow-*`，**缺一个就静默失效**。
- 遇到"按钮点了没反应"，**先查该 API 是否已在 capabilities 授权**，再怀疑业务代码。
- 关键路径上调用可能未授权的 API 必须加兜底：本项目 `doGeoSave` 里 `win.isMaximized()` 写成 `.catch(() => false)`，否则一旦被拒会中断整个几何保存（连窗口尺寸都存不下来）。
- 注意区分：`setAlwaysOnTop` 走的是**自定义 Rust 命令**（`lib.rs`），不受窗口 ACL 限制，不需要授权。

### 7.13 `.cmd` 脚本必须是纯 ASCII（否则中文注释会被当命令执行）

**现象**：双击 `scripts\build_run.cmd`，终端刷出一大串：

```
'級锛?' 不是内部或外部命令，也不是可运行的程序或批处理文件。
'満鍣ㄤ笂鐢ㄣ€傜幡...' 不是内部或外部命令...
'J' 不是内部或外部命令...
```

**原因**：`cmd.exe` 是**逐字节**读 `.cmd` 的，并用**当前 ANSI 代码页**解码（中文 Windows = 936/GBK）。
文件若存成 UTF-8（编辑器默认），中文的 UTF-8 字节被按 GBK 解码后变成一串无意义字符，
其中某些片段会脱离注释、被 cmd 当成命令去执行 → 上面那些报错。**这不是脚本逻辑错，是编码错。**

**规则**：

- `scripts\*.cmd` 与根目录 `build.cmd` **一律只用 ASCII**（英文注释与 echo）。中文说明放进 `docs/`。
- `chcp 65001` 不是可靠解法：cmd 是边读边解码的，改代码页的时机不可控，且在多字节字符下仍有已知问题。
- 同理适用于**被脚本生成的文件**（`build_portable.cmd` 生成的 `run.bat` 也保持 ASCII）。
- `.ps1` 另说：PowerShell 5.1 读取无 BOM 的 `.ps1` 也按 ANSI 解码，所以 `gen-icons.ps1` 同样保持 ASCII（它本来就是）。

> 已因此在 `_env.cmd` 头部写了醒目警示：`!!! KEEP THIS FILE ASCII-ONLY !!!`。
> 验证方法（应全部为 0）：把文件按字节读一遍数 >127 的个数。

### 7.14 在这台机器上重装依赖时踩到的三个新坑（pnpm 12 + 版本对齐）

旧文档写的是 pnpm 10.10；本机实际是 **pnpm 12.4.1**，行为变了三处，全新安装时会连撞三次：

**① `registry.npmjs.org` 连不上（超时），构建卡在 "Failed to fetch metadata"**

pnpm 12 默认会做 `Verifying lockfile against supply-chain policies`（134 条），要访问 registry。
本机直连 npmjs 不通，`--offline` / `--config.verify-deps-before-run=false` 都绕不过。

解决：项目级固定镜像源（已写进 `.npmrc`）：

```ini
registry=https://registry.npmmirror.com/
```

`scripts/install2.cmd` 也带同样的 `--registry` 参数，两者保持一致。

**② `ERR_PNPM_IGNORED_BUILDS`：esbuild 的安装脚本被拦**

`package.json` 里的 `pnpm.onlyBuiltDependencies` **已不再被读取**（pnpm 会打 WARN 说明），
这个白名单搬到了 `pnpm-workspace.yaml`。已在项目根建了该文件：

```yaml
onlyBuiltDependencies:
  - esbuild
```

esbuild 的安装脚本负责取平台二进制，不允许执行则 vite 起不来。

**③ `Found version mismatched Tauri packages`：前后端版本必须同一 minor**

Cargo.toml 里插件写的是宽松的 `"2"`，全新 `cargo update` 会拉到最新 minor，
而 npm 侧按 `package.json` 的范围装 —— 两边只要 minor 不同就**直接拒绝构建**。

本次实际链（修一条冒出下一条，建议一次做到位）：

```
tauri-plugin-dialog 2.7.3 : @tauri-apps/plugin-dialog 2.8.1
  → cargo update -p tauri-plugin-dialog --precise 2.8.1
tauri 2.12.1 : @tauri-apps/api 2.11.1
  → pnpm add @tauri-apps/api@2.12.1 ; pnpm add -D @tauri-apps/cli@2.12.1
```

**检查手段**：`pnpm tauri info` —— 末尾若列出 mismatched 就是还没对齐。

> 教训：Cargo.toml 用 `"2"` 这种宽松范围，在"很久没装依赖、一次全量更新"的场景下
> 会把整条依赖树推到最新，与前端逐步升级的版本必然错开。
> 想要可重现的构建，就得接受"两边一起升"或"把范围写死"二选一。

### 7.15 构建脚本曾经会在失败时启动旧的 exe

`scripts/build_run.cmd` 原先把 `vite build` / `tauri build` / `start exe` 串在一起，
**不看退出码**。于是构建失败时它照样 `start` 上一版 exe —— 界面看起来正常，
实际跑的是几天前的二进制，极难察觉（排查别的问题时会被引到完全错误的方向）。

现在改为：任一阶段 `exit != 0` 就打印 `[ERROR] ... NOT launching` 并停在 `pause`。

---

## 8. 待办路线图

| 优先级 | 事项 | 说明 |
|---|---|---|
| 高 | 插件机制 | ✅ 已实现（见 §8.1）：`plugins/<id>/plugin.json` + sidecar，扫描到就注册能力 |
| 高 | 本地推理插件 | ✅ 已实现：llama.cpp 的 `llama-server.exe` 作 sidecar，暴露 OpenAI 兼容接口，核心无特殊代码 |
| 高 | **绿色文件夹版** | ✅ **已实现**（见 §8.3）：`scripts/build_portable.cmd` 产出 `QuickAI\{quickai.exe, run.bat, data\, plugins\}`；`run.bat` 里 `set QUICKAI_HOME=%~dp0data`，数据全部留在自己的目录，整机拷走即用 |
| 中 | 知识库 | 依赖 embedding 槽 + sqlite-vec（embedding 槽仍为空） |
| 中 | Agent | ✅ **主循环已实现**（详见 `docs/agent.md`）：function calling + 工具路由 + 工具型插件。实例插件 **web-tool（联网工具）已落地并跑通**（`plugins/web-tool/`，端口 17834，内嵌 SearXNG 18080）；旧的 web-search 插件已废弃。实现与踩坑见 `docs/联网工具插件方案评估.md` §十一 |
| 中 | 会话持久化 | ✅ 已实现：**SQLite**（`<data_dir>/conversations.db`），行级「未变不写」，重启保留 |
| 中 | 历史对话检索（Agent 记忆 阶段 1） | ✅ 已实现：`search_conversations` / `read_conversation` / `read_conversation_steps` 三条独立通道；受「允许检索历史对话」开关控制（**默认关闭**）。详见 `docs/上下文记忆调研与Agent记忆方案.md` |
| 中 | 会话内压缩 | ✅ 已实现：长会话自动把早期轮次压成摘要（未压缩部分 > 24 轮触发，保留最近 8 轮），记录一条不删 |
| 低 | 数据目录可配置 | ✅ 已实现：`AppConfig.data_dir`，设置页可改，搬库无需重启——**「绿色文件夹版」的前置已具备** |
| 低 | 导出对话（Markdown） | ✅ 已实现：`export_conversations`，见 §13.10 |
| 低 | 会话列表 / 多会话 | ✅ 已实现：`list_conversations` / `create_conversation` / `update_conversation` + 侧边栏 |

> 📌 **本轮对照 `docs/前期需求文档.txt` 的核对结论**
> 1. ~~**与需求的偏差**：`store.rs` 用 JSON 而非 SQLite~~ —— **✅ 偏差已消除**：会话已迁入 SQLite
>    （`<data_dir>/conversations.db`，见 `docs/数据存储分层与SQLite改造方案.md`）。
>    注：知识库所需的**向量表仍未建**（要先有 embedding 消费者，见 §8.2）。
> 2. **路线图过期项已更正**：「Agent」「会话列表 / 多会话」曾标记为未做，实际均已实现。
> 3. **不属于本项目**：外层 `ref/`（参考项目：chatless / pot-desktop / qwen-agent 等）与 `openhuman/` 是参考资料，不要纳入本项目版本管理。

### 8.1 插件机制（已实现）

设计目标：**核心是「能力调度器」，对插件是什么一无所知**，只知道插件起来后是一个 OpenAI 兼容地址。插件全部可拆换——删目录即消失，不污染主配置。

```
plugins/                         ← 与 quickai.exe 同目录（plugins_root = 兄弟目录）
└── local-llm\
    ├── plugin.json              ← 插件清单（插件自己拥有，不进主配置）
    ├── 放这里.txt               ← 提示把 exe 解压/放进这里
    ├── llama-b11146-bin-win-vulkan-x64\
    │   └── llama-server.exe     ← sidecar，提供 OpenAI 兼容 API
    ├── models\                  ← 用户自己放 GGUF（如 qwen2.5-3b-instruct-q4_k_m.gguf）
    └── sidecar.log              ← sidecar 的 stdout/stderr，排查"起了但没起来"
```

```jsonc
{
  "id": "local-llm",
  "name": "本地模型推理",
  "provides": ["chat"],          // 能力，可加 "vision" 等
  "runtime": {
    "command": "llama-b11146-bin-win-vulkan-x64/llama-server.exe",  // 相对插件目录
    "protocol": "openai-compatible",
    "port": 17832,               // ⚠️ 见 §7.10：这个端口必须真正传给 sidecar
    "args": [],                  // 空→默认 -m {model} --port <port> [--mmproj {mmproj}]；支持 {model}/{port}/{mmproj} 占位符
    "mmproj": "models/mmproj-f16.gguf"   // 视觉投影文件：与底座 GGUF 一起加载，同一实例既能聊天也能看图；留空＝纯文本模型
  },
  "enabled": true,
  "autostart": false             // 跟随程序启动（setup 里 spawn 后台任务拉起）
}
```

核心行为：
- 启动时扫描 `plugins\`，每个有效清单注册成一个 `plugin:local-llm` provider（不写主配置，删目录即消失）。
- 懒启动：只有在能力槽真正指向它、且首次请求时才拉起 sidecar（`PluginHost::spawn_if_needed`）；`ensure_plugin_ready` 轮询端口直到就绪或 90s 超时。
- 配置存回各自 `plugin.json`，与核心解耦 → **插件可独立拆换**。
- 没有插件目录时不加载任何推理相关库，体积和启动速度不受影响。

**一站式配置（推荐用法）**：插件编辑面板里用「选择文件…」分别选「对话模型（底座 GGUF）」和「视觉投影文件（mmproj）」——这俩是配套的一组，不要拆开选（用选文件而非下拉，便于模型按文件夹分放）。点保存时，`save_plugin_config` 会：① 把启动文件/端口/参数/mmproj 写回 `plugin.json`；② 若选了底座模型，自动把这个插件挂到「对话」能力槽（配了 mmproj 时一并挂「视觉」槽）。这样不用再到「能力分配」里手动点一遍。视觉请求落到带 mmproj 的同一实例即能看图。

> 配置即存即生效：设置面板任意改动均为**防抖自动落盘**（已移除底部「保存设置」按钮），保存插件配置后**不再自动跳转到对话页**。若服务正在运行且 model/mmproj/port/command/args 变化，会**自动停止并重新拉起**（换模型/投影必须重启进程，无需手动 restart）；手动 stop/start 仍可用。改端口后若还超时，先看 `sidecar.log` 里实际 `listening on` 的是哪个端口（§7.10）。

---

### 8.2 插件功能扩展（本会话分析）

原始设想（见 `前期需求文档.txt`）：插件是可选文件夹，**删掉即回到极简模式**；除已实现「本地推理插件（local-llm）」外，后续插件类型包括 **知识库插件（knowledge）**、**Agent 插件（agent）**。**联网能力并入 Agent**（作为 Agent 的一个 search 工具）。

依赖分两条独立线（不要混淆）：

- **Agent + 联网线**：前置是 **function calling（工具调用）**——工具注册表 + chat completions 的 `tools`/`tool_calls` 循环。做好它既能落地 Agent 插件，也能让模型自主联网搜索。
- **知识库线**：前置是 **embedding 消费者**（+ sqlite-vec）。与 Agent 线无关，可并行。

| 优先级 | 方向 | 说明 / 前置 |
| --- | --- | --- |
| P0（Agent 线前置） | function calling 基础设施 | ✅ 已实现：工具注册表 + `tool_calls` 循环（`provider.rs` + `lib.rs`）。Agent 与 agentic 联网的共同底座 |
| P1 | **联网工具**（`web_search` + `web_fetch`），**插件形态** | 🟡 **插件侧已完成并跑通**（`plugins/web-tool/`）：自包含文件夹 = embeddable Python + SearXNG + `server.py`（纯标准库）+ `plugin.json`，可随意换电脑、即开即用；设置面板有「HTTP 代理」配置项（SearXNG 是独立进程，不继承浏览器/系统代理）。详见 `docs/联网工具插件方案评估.md` §十一。<br>⬜ **核心侧三项前置，已全部完成（2026-10-13）**：① ✅ 超时/连接超时/重试可逐工具配置（`ToolLimits` + `AppConfig.tool_cfg` + `core_tool_fields`，见 `工具运行参数与超时可配方案.md`）② ✅ **工具结果截断**（`agent.md` §5 第 ⑨ 条）——`truncate_tool_result`，逐工具可配上限，默认 12000 字符 ③ ✅ **危险工具审批**（第 ⑧ 条）——`tool://approve` 事件 + `approve_tool` 命令 + 前端弹窗。详见 §15 |
| P0（知识库线前置） | embedding 消费者 | 新增 `generate_embedding` 命令并接入，让已声明的 `embedding` 能力真正可用——**知识库插件的前置** |
| P1 | 知识库插件 | embedding + sqlite-vec 的检索/问答插件（按前期设想 `plugins/knowledge\`） |
| P2（支撑） | 新增插件向导 UI | 选目录/exe → 生成 `plugin.json` → 重扫，降低接入门槛（当前只能手放目录） |
| P2（支撑） | 能力自动挂载扩展 | ✅ 已完成（2026-10-16）：插件对外能力 = `provides` ∪ `config_ui` 里声明的 `capability`（`plugin.rs::declared_caps`），**任何槽都行**；扫描时对未知能力名记警告。剩下的"手动"只发生在插件既不写 `provides` 也不声明 `capability` 时 |
| P2（支撑） | 多协议 / 远程插件化 | 支持非 `openai-compatible` 协议；或把「云端服务」也纳入插件生命周期统一管理 |

已知限制：`embedding` 能力已声明但无后端消费者；插件仅支持 `openai-compatible`；一个插件以单一 model 提供全部能力，无法按能力细分模型/参数。

**插件的能力由插件自己定义**（2026-10-16 核实）：

- 对外能力 = 清单 `provides` ∪ `config_ui[].capability` 里声明过的槽，见 `plugin.rs::declared_caps`。
  并上 `config_ui` 是因为：字段的 `capability` 会把值写进**能力槽**却不动 `provides`，
  而能力分配的下拉按 `capabilities` 过滤 —— 不并上就会出现"槽里有它、下拉选不到"的矛盾。
- 核心**不代改**插件能力：设置页的能力勾选框对插件不渲染（`SettingsView` 里 `!isPluginProvider`），
  `fillSlot` 那条"补 capabilities"的联动也显式跳过插件。要改只能改 `plugin.json`。
- 扫描时校验取值（`plugin.rs::scan`）：不在 `config::CAP_KEYS` 里的名字只记 stderr 警告，
  **不丢弃、不禁用** —— 于是将来新增能力槽时，老 exe 遇到声明了新能力的插件也不会把它判死。
- 新增能力槽只需改四处，`CAP_KEYS` 是名字的唯一登记处（清单见 `config.rs` 顶部该常量的注释），
  **校验逻辑不用动**。

---

### 8.3 便携版（绿色文件夹版，✅ 已实现）

产出结构（`scripts/build_portable.cmd`）：

```
dist\QuickAI\
  quickai.exe
  run.bat          ← set "QUICKAI_HOME=%~dp0data" 然后 start quickai.exe
  data\            ← config.json / conversations.db / skills/ / prompts/
  plugins\         ← 可选，删掉即回到极简模式
```

三条要点：

1. **数据根目录由环境变量 `QUICKAI_HOME` 决定，优先级最高**——高于配置里的 `data_dir`，也高于 Tauri 的 `app_data_dir`。实现在 `config.rs::home_override`，读取点在 `db::data_dir`；两者都返回后由 `db::db_path` 拼出 `conversations.db`，`library.rs` 的 skills/prompts 同理。
2. **便携态下设置页的数据目录不可改**：前端用 `portable_mode` 命令判断并给出提示（此时灰掉目录选择）。这是刻意的，避免用户在便携版里把数据指回 `%APPDATA%`。
3. **plugins 目录自动打包**：脚本优先拷 `src-tauri/target/release/plugins`（构建产物里的兄弟目录，因为 `plugins_root` 是 exe 的同级），没有则退回仓库里的 `plugins/`。

> 注意：`.gitignore` 里排除了 `plugins/**/python_embeded/`、`plugins/**/searxng/`、`plugins/**/models/`、`*.gguf / *.bin`——这些是可再获得的第三方运行时/权重。**插件自己写的源码（`plugin.json` / `server.py` / `setup.bat` / `README.md`）是要入库的**，别顺手把整个 `plugins/` 忽略掉。

---

## 9. 常见修改指引

| 想改什么 | 改哪里 |
|---|---|
| 加一种新能力（如 TTS） | ① `config.rs` 加 `Option<SlotRef>` 字段 ② `SettingsView` 的 `ALL_CAPS` + `slotEditor` ③ `provider.rs` 加调用函数 ④ `lib.rs` 加命令 + `generate_handler` ⑤ `api.ts` 加封装 ⑥ `ChatView` 加模式 |
| 改窗口**默认（初始）**尺寸 / 标题 | `src-tauri/tauri.conf.json`（只是初始尺寸；运行期尺寸记在 `config.json`，见 §7.11） |
| 改窗口几何的保存 / 还原逻辑 | `lib.rs::persist_geom` + `setup` 里的还原 + `App.tsx` 的 `doGeoSave` / `onResized` / `toggleCollapse`（见 §7.11） |
| 改 Tauri 权限（窗口/命令授权） | `src-tauri/capabilities/default.json`（缺权限＝静默失效，见 §7.12） |
| 改"填模型→同步服务能力"、"删服务→清能力槽" | `SettingsView.tsx` 的 `fillSlot` / `removeProvider` |
| 改默认快捷键 | `config.rs` 的 `Default::default()` |
| 改样式 | `src/styles.css`（全部在这里，无 Tailwind） |
| 改托盘/快捷键逻辑 | `lib.rs` 的 `setup` 与 `toggle_window` |
| 改权限（如文件读写） | `src-tauri/capabilities/default.json` |
| 改插件 sidecar 启动/端口/参数 | `plugin.rs::spawn_if_needed`（端口注入、占位符）、`plugin.rs::save_manifest`（写回 plugin.json） |
| 改插件编辑 UI | `SettingsView` 的插件编辑区（`pluginCfg` / `savePluginEditing`） |
| 改 `/` 命令与 `@` 引用的解析 | `src/lib/commands.ts`（`parseInput` / `getSlashToken` / `getAtToken`）；新增用户技能只需往技能库加一条，`allCommands` 会自动合并 |
| 打便携版 | `scripts/build_portable.cmd`（产出结构与环境变更见 §8.3） |
| 改数据根目录优先级 | `config.rs::home_override`（`QUICKAI_HOME`）+ `db.rs::data_dir`（解析链） |
| 改备份内容 / 加自动恢复 | `lib.rs::create_backup` + `copy_dir_all`；UI 在 `SettingsView` 的「数据存储」区块（§13.12） |
| 加测试 | 前端 `src/lib/commands.test.ts`（vitest）；后端在各文件末尾的 `#[cfg(test)] mod tests`（`cargo test --lib`）。两条都走 `scripts\test.cmd`（§16） |
| 改历史检索 / 是否用全文索引 | `db.rs` 顶部注释 → `tools.rs` 里 `BuiltinCtx` 的检索实现；先看懂为什么是 LIKE（§13.11） |
| 改会话压缩策略 | `lib.rs::maybe_compress`（阈值 `MAX_TURNS` / `KEEP_RECENT`）+ `build_prior` 里的摘要注入 |
| 加/改图床预设 | 内置 `src-tauri/src/presets/image_hosts.json`（要重新构建）；用户级放数据目录 `image_hosts.presets.json`（重启生效，id 同名覆盖内置）。加载与合并见 `presets.rs`，交互见 §12.8 |
| **新增一个能力槽** | 四处：① `AppConfig` 加字段 ② `config::CAP_KEYS` 加名字 ③ `all_caps()` 加一项 ④ 前端 `ALL_CAPS` + 一行 `slotEditor(...)`。**校验不用改**（以 `CAP_KEYS` 为准） |
| 改插件能力的计算方式 | `plugin.rs::declared_caps`（provides ∪ config_ui 声明）；未知取值的警告在 `plugin.rs::scan` |

---

## 10. 参考项目

| 项目 | 位置 | 参考价值 |
|---|---|---|
| pot-desktop | `ref/pot-desktop` | 交互范式：快捷键唤起、托盘、窗口显隐（**GPL-3.0，只参考不抄代码**） |
| chatless | `ref/chatless` | 窗口样式（**Tauri 2 + Next.js**，只参考 UI） |
| Infinite-Canvas | `ref/Infinite-Canvas` | 多平台 API 生图/生视频的**协议兼容层**：provider 抽象（protocol + image_request_mode + 端点覆盖）、异步任务提交轮询、状态词表与多候选轮询 URL、参考图 multipart 上传（见 §10.1） |

注意：pot-desktop 是 Tauri 1.8 的旧 API（`GlobalShortcutManager`/`SystemTray`），本项目用 Tauri 2（`tauri_plugin_global_shortcut`/`TrayIconBuilder`），思路照搬、代码不通用。chatless 用 Next.js，桌面端属额外负担，本项目改用 Vite 以保证冷启动速度。

### 10.1 Infinite-Canvas 的 API 生图 / 生视频（可借鉴点）

位置：`ref/Infinite-Canvas`（Python/FastAPI + 画布前端）。它对接了大量"OpenAI 兼容但又不完全兼容"的第三方平台，兼容层设计值得抄思路（不抄代码，许可证不同）：

**1）Provider 抽象：一个协议标签 + 一个请求模式标签 + 端点可覆盖**
```
protocol:          openai | apimart | gemini | volcengine | runninghub | jimeng | codex
image_request_mode: openai | openai-json | openai-video-proxy | openai-responses | tudou-async
端点覆盖:          image_generation_endpoint / image_edit_endpoint（留空用默认）
模型分栏:          image_models / chat_models / video_models 各自独立
```
还带**自动识别**：按 `base_url` 或模型名前缀推断 `image_request_mode`（如 `apihub.agnes-ai.com` → `openai-json`），未知则回落到配置值。→ 对照本项目：目前只有 `base_url + api_key + model` 三元组，画的/视频的**端点方言差异**没有表达位（`SlotRef.endpoint` 只能整体覆盖）。

**2）生图：默认同步，但兼容"异步任务"与三种参考图传法**
- 默认 `POST /v1/images/generations`，body `{model, prompt, size, response_format:"url", n:1, quality?}`。
- 图生图优先走 multipart `/v1/images/edits`；`openai-json`（Agnes）模式则**一律走 `/images/generations`**，参考图塞进 `extra_body.image=[dataURL]`，且不带顶层 `response_format/n/quality`；GPT-Image-2 明确禁止走 JSON 生成接口。
- `/images/edits` 失败时，非 GPT-Image-2 平台**回退**到 `/images/generations` + `image:[]`（grsai 风格）。
- 异步平台：提交 `/v1/images/generations/async`（或 ModelScope 用请求头 `X-ModelScope-Async-Mode: true`）→ 拿 `task_id` → 轮询 `/v1/images/tasks/{id}`。
→ 对照本项目：`generate_image` 已支持**多张参考图**——`lib.rs` 不再只取 `images.first()`，改为把整组参考图（@引用 + 上传项）原样下传；`provider.rs` 在单图时 `image` 仍为字符串（向后兼容），多图时 `image` 设为 data URL **数组**（OpenAI 兼容端点的多参考图约定）。尚未实现异步任务分支。前端绘图分辨率档位封顶 **1MP**（0.25/0.5/1MP，已移除 2MP/4MP）。

**3）生视频：统一"提交 → 轮询"，且所有地址都是候选列表**
- 提交端点按平台给**候选列表**（默认 `[{base}/v1/videos/generations, {base}/v2/videos/generations]`；apimart `/v1/videos/generations`；volcengine `/api/v3/contents/generations/tasks`；玉玉 `/v1/video/create`；Agnes/灵境/土豆 `/v1/videos`）。
- body 通用字段：`model / prompt / seconds(时长) / size|aspect_ratio / input_reference|images / watermark`；参考图是本地文件时走 **multipart `input_reference`**。
- 轮询同样是**候选 URL 列表依次尝试**（OpenAI 风格 `/v1/videos/{id}` 优先，再试平台原生 `/v1/video/query?id=`），带总超时与最小间隔（≥2s）。
- 状态判定用**词表**而非等值：`SUCCESS/SUCCEEDED/COMPLETED/DONE/FINISHED/OK/READY` 为成功，另有一组失败词表；成功后从响应里抽 `video_output_urls`（URL 直接返回 / 或下载到本地）。
→ 对照本项目（已按 agnes 视频接口**实测跑通**）：提交 `POST {base}/videos`（base 含 `/v1`），请求体 `{model, prompt, mode, size, aspect_ratio, seconds}`，其中 `mode` 必填（`text`/`keyframe`/`reference`，当前 UI 固定 `text`）、`size` 对 Flash 强制为 `"720P"`（其它值 → HTTP 400，故 UI 的 480P/1080P 仅对非 Flash 模型有效）、`seconds` 为字符串；`buildVideoParams` 输出 `{mode, size, aspect_ratio, seconds}`，不再算 width/height。提交响应同时含 `id`/`task_id`/`video_id`，轮询用 `video_id`（已在 `extract_task_id` 中优先取）。异步轮询端点为 **`GET {host}/agnesapi?video_id={id}&model_name={model}`**——注意在 **host 根、不在 `/v1` 下**（代码里剥掉 base 末尾的 `/v1`），任务 ID 用 `video_id`。轮询间隔 5s（官方建议 1–2s，免费额度下放缓避免 429）；`status:"completed"` 才算完成，`failed` 视为失败；完成时视频地址在**顶层 `url`** 字段，直接返回给前端 `<video>` 播放，无需再走 content 下载端点。绘图 MP 封顶 1MP（见上）。设置里视频能力不暴露「接口路径 / 附加参数」（路径固定 `/videos`，参数由界面生成）。

**生视频开发踩坑（已修复）：**
- *429 限流假死*：原候选列表一次发送连打 4 个端点，免费额度极小直接打爆 → 改为仅 `404`（路径错）才换下一个端点，其余状态码立即返回、不再探测。
- *假完成 + 下载 404*：早期把 `status:"success"`（接口受理成功）误判为“视频已生成”，且轮询端点误拼成 `/v1/agnesapi`、下载路径猜成 `/videos/{id}/content`（404）。按官方文档修正：轮询端点到 host 根、终态严格为 `completed`、地址取顶层 `url`。
- *进度文案*：提交后显示「已提交任务，等待生成…」，轮询期间只显示「生成中…{秒}s」，不显示不准确的百分比与请求参数。

**已知限制（尚未做）**：图生视频/首尾帧的参考图需可公开访问 URL（agnes 不接受 base64，属已知限制）；`size` 锁 720P 仅对 Flash 有效；Volcengine/玉玉等平台专属路径、多平台方言适配（目前仅 agnes 形状）。

**4）总体思路**：把平台差异**收敛在 provider 判定函数与端点头/体构造里**，UI 与业务只认统一的 `CanvasImageRequest / CanvasVideoRequest`。本项目可按同样思路在 `provider.rs` 里扩"方言适配"，而不是在 UI 上堆平台分支。

**5）另外两条线**（本项目暂不需要）：本地 ComfyUI 工作流、RunningHub（ComfyUI-as-a-Service）的 `openapi/v2` 应用/工作流调用——提交时传**节点字段值**（`nodeId::fieldName`），再轮询取结果。

---

## 11. 事件记录：配置整份丢失（尚未完全定位）

### 11.1 现象
打包（`scripts/build_run.cmd`）完成后的**首次启动**，出现：
- **服务配置（providers）丢失**；
- **能力分配（chat / vision / image / video 的槽位）丢失**；
- **窗口尺寸丢失**，窗口只剩标题栏大小。

三者曾被当成同一件事：**整份 `AppConfig` 被默认值替换并落盘**（不是单个字段损坏）。

> ⚠️ **2026-10-12 更正**：第三项（窗口尺寸）**与前两项不同源**，已单独定位并修复——
> 它是"最小化窗口时把最小化后的尺寸（144×19）当成用户缩放写进了 `win_w/win_h`"，
> 只涉及两个字段，与整份配置被替换无关。详见 `存疑问题清单.md` §二。
> 因此排查前两项（providers / 能力槽丢失）时，**不要再把窗口尺寸当成同一线索**。

### 11.2 关键位置（下次直接看这里）
| 用途 | 路径 |
|---|---|
| 配置文件 | `%APPDATA%\com.quickai.app\config.json`（**始终在此**，不随数据目录搬） |
| 对话数据 | `<data_dir>/conversations.db`（SQLite；`data_dir` 可在设置里改，默认 = 上项所在目录） |
| 技能库 | `<data_dir>/skills/<触发名>/SKILL.md` + `refs/`（按条目分文件） |
| 提示词库 | `<data_dir>/prompts/<名称>.md`（按条目分文件） |
| **运行日志** | `%APPDATA%\com.quickai.app\quickai.log` |
| 解析失败时自动留存的损坏副本 | 同目录下 `<文件名>.corrupt.<时间戳>.json` |

### 11.3 日志能给出什么（已加，见 `config.rs::log_line`）
每次启动与每次写盘都会追加一行：
```
[<UNIX秒>] load: path="..." bytes=2185
[<UNIX秒>] load: 解析成功 providers=1 chat=3 vision=3 image=2 video=0 win=Some(914)xSome(760) pos=(...)
[<UNIX秒>] startup: 还原记住的尺寸 914x760      ← 或无记住尺寸 → 使用初始默认尺寸
[<UNIX秒>] startup: 还原后实际尺寸 930x769
[<UNIX秒>] save[persist_geom]: providers=1 ... win=Some(914)xSome(760) pos=(...)
[<UNIX秒>] save[save_config(前端)]: providers=1 ...
```
**排查口诀**：
- 看 `load` 那行的 `providers=` —— 若启动时就已经是 0，说明**文件在本次启动前就已被写空**；
- 若 `load` 正常、后面某条 `save[...]` 把 `providers=` 变成 0，**那条的 `[...]` 就是凶手**（`persist_geom` 或 `save_config(前端)`）；
- 出现 `load: 解析失败` 或 `配置为空或不存在` → 对应去找 `.corrupt.*.json` 抢救。

### 11.4 已掌握的事实
1. 写盘者只有三处：`persist_geom`、`save_config`（前端调用）。
2. `AppConfig::default()` **只在 `load` 的兜底分支出现** ⇒ 默认值只能来自：①`load` 读到空/不存在/坏文件；②前端传了一份空配置。
3. `config::save` 是**原子写**（写 `config.tmp` → `rename`），强杀不会留下半截 JSON。
4. 没出现 `.corrupt.*` 时，"回退默认"只可能是**文件为空或不存在**（这两种分支不写损坏副本）。
5. 打包脚本 `taskkill /F` 强杀旧实例 ⇒ 不走正常退出，最后一次防抖（设置 300ms / 几何 250ms）可能未落盘。

### 11.5 仍未确定的一点

> **决策（2026-10-15，用户确认）：挂起，等复现。**
> 这是很早之前的现象，当时操作不明，之后从未再触发，因此**不再主动追查**。
> 保持现状即可——日志已就位，真出问题时按 §11.3 的口诀定位是哪条 `save[...]` 把 `providers` 写成 0。
> 另：§11.7 的三条加固已做完并**决定保留**，它们的作用是"让下一次能留下证据"，
> 而不是"证明解决了什么"。
**`load` 究竟是"读到空文件"，还是"被前端的空配置覆盖"** —— 现有证据无法二选一。已加日志，下次复现一眼可辨（见 §11.3）。

### 11.6 本轮已做的加固
- `persist_geom` **不再写尺寸**、不再做"当前尺寸兜底写入"（那会在窗口未还原/未显示时把错误尺寸写死，是"只剩标题框"的成因）。
- 窗口尺寸模型改为确定的：**首次用初始默认尺寸 → 之后用保存尺寸**，去掉所有"尺寸是否合理"的猜测判断（含之前的闭环校正与阈值判断）。
- 保存/设置统一为**内部尺寸口径**（`innerSize()`），消除边框差值累加（见 §7.11 第 2 条）。
- 全流程加**运行日志**（见 §11.3）。

### 11.7 加固项

> **2026-10-15 更新**：下面 1/2/4 已做完；3 因风险较高暂缓（说明见后）。

1. ✅ **写盘保护**（做法与当初设想略有不同，理由见下）：
   保存时若本次内容把 `providers` 清空、而磁盘上现有的非空，则
   **先复制一份 `config.json.pre-empty-<时间戳>` 再写盘**，并在日志里留一条 `warn:`。
   - **为什么不直接拒绝覆盖**：用户可能就是主动把服务全删了，拒绝会变成误伤，
     而且用户会看到一个"保存失败"却不知道为什么。留副本 + 显式告警，
     既不打断正常操作，又保证任何一次清空都可回滚、可追溯。
2. ✅ **`config_path` 不再退化到当前目录**：改为返回 `Result<PathBuf, String>`，
   取不到 `app_data_dir()` 就报错（`load` 记致命日志并回退默认，`save` 直接不写盘）。
   这是四条里**最可能就是真凶**的一条：`start` 拉起 exe 时 CWD 与双击不同，
   旧实现会把 config.json 落到进程当前目录，于是"读"和"写"可能不在同一个地方，
   表现就是配置莫名其妙变空。
3. ⬜ **`SettingsView` 草稿跟随 prop**：**暂缓**。
   草稿与防抖保存是配套的，盲目让 draft 跟随 prop 会在用户正在编辑时把输入冲掉
   （比现在的问题更糟）。要做就得先区分"外部变更"与"本地未落盘编辑"，
   属于需要单独设计的改动，不混在加固里顺手做。

   > **别把影响范围说错了**（2026-10-15 核实）：
   > 服务 / 图床 / 工具三类卡片走的是**独立编辑态**（`editing` / `hostEditing` /
   > `toolDraft`），只在点「保存」时才合进 `draft`，**在卡片里打字不会触发防抖保存**，
   > 所以"跟随 prop"对它们无害。
   > **唯一的例外是「能力分配」区块**：`slotEditor` 里的「模型名」「附加参数」
   > 「接口路径」是**直接改 draft** 的文本输入，敲一个字符就触发一次 300ms 防抖保存。
   > 只有这两三个框会在"跟随 prop"后出现"打字被冲掉"。
   > 所以修法仍然建议走**换底稿**（保存时以 `configRef.current` 为底，
   > 而不是渲染时捕获的旧 `config`），而不是加 effect。
4. ✅ **打包脚本优雅退出**：`build.cmd` / `build_run.cmd` / `build_portable.cmd`
   都改成"先 `taskkill`（不带 /F）→ `timeout 2` 给防抖落盘留时间 → 仍存活才 /F"。
   直接 `/F` 会截断最后一次防抖写入（设置 300ms / 几何 250ms），
   这本身就能解释一部分"我改了但没保存"。

---

## 12. 公网图床模块（image host）

参考图生视频 / 生图时，本地图片（data URL）需要上传成**公网可访问的 URL**——很多服务（尤其图生视频，如 Agnes）拒绝 base64 / data URL，只认 http(s) 链接。图床模块就是把本地参考图上传成直链，再交给下游接口。

### 12.1 数据模型（config.rs）

`AppConfig` 上**不再用单个图床字段**，而是图床列表 + 「当前生效」指针（与 `providers` 的服务列表同源管理范式）：

```jsonc
{
  "image_hosts": [
    {
      "id": "host-xxx",      // 唯一 ID，用于列表管理 / 当前使用选择
      "name": "我的 ImgBB",  // 展示名（下拉里显示）
      "kind": "imgbb",       // imgbb（内置）/ custom（自定义）；空 = 未启用
      "endpoint": "",        // imgbb 留空用默认；custom 必填
      "api_key": "xxx",      // imgbb 必填；custom 可选（看你的图床）
      "file_field": "image", // 自定义：multipart 文件字段名（默认 image）
      "url_path": "data.url",// 自定义：响应 JSON 取 URL 的点分隔路径（默认 data.url）
      "auth_header": "",     // 自定义：空=Bearer；header:NAME / query:NAME
      "expiration": 3600     // ImgBB 自动删除（秒）；0 = 不启用；范围 60-15552000
    }
  ],

  // 各模式各自持有的一份媒体参数。图床是**可配参数**，不是任何模式的固有属性。
  "params_chat":  { "image_host": null },
  "params_image": { "image_host": null },
  "params_video": { "image_host": null }
}
```

> 旧版是单个 `image_host` 字段，升级时 `config.rs::migrate_legacy_image_host` 会在 `load` 里把它迁成列表第一项，已配好的 ImgBB 不会丢。

#### 图床参数的三态与各模式默认（`ModeMediaParams.image_host`）

| 取值 | 含义 |
|---|---|
| `null` | 未设置 → 走**该模式的默认策略** |
| `''` | 用户显式设为"不使用" |
| `'host-xxx'` | 用户指定用某个图床 |

各模式默认策略（`config.rs::image_host_for_mode`）：

| 模式 | 默认 | 说明 |
|---|---|---|
| 对话 | **不使用** | 附件以 data URL 内联喂给模型，不需要公网化 |
| 绘图 | **不使用** | 多数生图接口接受内联 base64 |
| 视频 | **使用首个 endpoint 非空的图床** | Agnes 等视频服务只认公网 URL |

> **范围边界（别当成 TODO）**：`ModeMediaParams` 目前**只有 `image_host` 一个字段**。
> 视频的分辨率/比例/时长（`vRes`/`vRatio`/`vSeconds`）与绘图的 `iMp`/`iRatio`/`iMode`
> **是 `ChatView` 的前端 `useState`，故意不纳入本结构、不持久化**。
> 原因：Agent 的参数**只取决于单次任务的需求**——由模型针对本次生成自行决定
> （`generate_video` schema 的 `size`/`seconds`），**不需要也不应与手动模式里用户当前设的值对齐**。
> 两条路径参数来源不同是设计使然，不是缺陷。

**取值看「生效模式」**，不是当前对话模式：
- 手动 → 当前模式（`generate_image` 命令 = 绘图，`generate_video` 命令 = 视频）；
- Agent 调工具 → **被调工具所属的模式**（`c.name == "generate_video"` → 视频，`generate_image` → 绘图）。

> 要点：Agent 只存在于对话模式，但**对话模式"关闭图床"只影响记录语义，管不到生成过程**——
> Agent 调视频工具时生效模式是视频，应按视频模式的参数决定是否上传。

### 12.2 支持的图床类型

| kind | 说明 | 关键字段 |
|---|---|---|
| `imgbb` | 内置，POST `https://api.imgbb.com/1/upload?key=<key>[&expiration=<秒>]` | `api_key` 必填；`expiration` 可选（3600=1h 自动删） |
| `custom` | 自定义任意 REST 图床 | `endpoint` 必填；`file_field` / `url_path` / `auth_header` 见下 |

**已移除**：`catbox`、`smms`（旧版支持，本轮按需求下线，相关 `upload_catbox` / `upload_smms` 已删）。

**custom 字段语义**：
- `file_field`：multipart 里文件字段名，默认 `image`。
- `url_path`：用点分隔路径从响应 JSON 取 URL，默认 `data.url`（支持 `data.links.url` 这类嵌套）。
- `auth_header`：
  - 留空 → `Authorization: Bearer <key>`
  - `header:NAME` → 用 `NAME` 请求头传 key（适合兰空图床等）
  - `query:NAME` → 用 `NAME` 查询参数传 key

### 12.3 后端流程

- 调度：`provider.rs::upload_image_to_host(host, image)` → 按 `kind` 分发 `upload_imgbb` / `upload_custom`；非法 kind 报错「支持 imgbb / custom」。
- `upload_imgbb`：`expiration > 0` 时才追加 `&expiration=`，否则照常上传；返回 `data.url`（回退 `data.display_url`）。
- `upload_custom`：POST `endpoint`，单文件 multipart，按 `url_path` 取 URL（`json_path_str` 辅助）；鉴权按 `auth_header` 三种方式；失败返回「图床未返回图片 URL（路径 xxx）」便于排查。
- 图片字节先 `decode_image_bytes`（支持 data URL / 本地路径）再上传。

**谁走图床**（`lib.rs::resolve_reference_images`，对 http(s) URL 原样透传、不重复上传）：
- ✅ `generate_image`（生图，参考图）→ 生效模式 `Image`。
- ✅ `generate_video`（图生视频，参考图 + 首帧 + 尾帧）→ 生效模式 `Video`。
- ❌ `send_message`（普通对话）— **不走图床**，附件直接以 data URL 喂给模型。

判定链（`resolve_reference_images(app, host, imgs)`）：
1. 有非 http(s) 的图（data URL / 本地路径）才算"需要上传"；没有则**不调用**图床。
2. 有需要上传的图，但生效模式未启用 / 无可用图床 → **不调用**，原样直传。
3. 两者都满足 → 真的调用内置工具 `upload_image`（见 §12.7）。

返回 `(解析后的图, 本次是否真的调用了图床)`——**后者是"是否使用图床"的唯一事实依据**，
不靠任何配置标志推断。

### 12.4 前端

**设置页（SettingsView.tsx）**：图床做成**服务列表**卡片，可「新增 / 编辑 / 删除」，与 providers 交互一致。
- `newHost()` 生成带 `id` 的新项。**不再自动设为"当前使用"**——视频模式在参数未设置时会
  自动取首个 endpoint 非空的图床，无需在此处维护全局指针。
- `upsertHost` / `removeHost` / `toggleHostEdit` / `setActiveHost` 维护列表与当前生效项。
- 类型下拉只有「未启用 / ImgBB / 自定义图床」；选 ImgBB 显示「自动删除（秒）」，选 custom 显示 endpoint / 文件字段 / URL 路径 / 鉴权方式。

**聊天输入框（ChatView.tsx）**：统一一个 `img-host-select` 下拉（**值绑定当前模式的 `params_*` 参数**，`''` = 该模式不使用），**只要上传了图片（`hasImage`）就出现在引用栏最前面**；「本次引用 @ / 全选 / 删除选中 / 替换为」仍只在有 `@引用` 时出现。

- 下拉值 = `modeImageHost ?? 模式默认值`（视频默认取首个 endpoint 非空的图床，其余为 `''`）。
- 改动 `onSelectImageHost(mode, id)` → 只写**当前模式**那份参数并立即 `saveConfig`，三个模式互不影响。
- 设置页删除某个图床时，会把指向它的模式参数清成 `null`，让其回落该模式默认。

> **已移除**：旧版那个"按 `mode` 把 `active_image_host` 置空 / 置首个 host"的 `useEffect`。
> 它会**覆盖用户的选择**，且让 Agent 在对话模式下被误判为"图床未启用"——是本次改造的主要病灶。

### 12.5 通用性边界（custom 不支持的场景）

custom 覆盖「标准 multipart + JSON 返回 URL」的多数图床，但**不是绝对通用**：
- 非 multipart 提交（原始二进制 `PUT`、JSON body 塞 base64、GraphQL）不支持。
- 响应非「点路径可达的 JSON URL」：纯文本返回（如 catbox 直回 URL 文本）、XML、URL 在数组下标里（`data[0].url`）不支持。
- 需额外必填字段（`album_id`、描述、body 内 token 等）不支持——只允许「文件 + 鉴权」。
- 特殊鉴权（OAuth、HMAC 签名、动态 token）不在范围。

### 12.6 已知缺口

- 聊天输入框**不支持直接输入/粘贴图片链接**当参考图：粘贴图片文件 → 本地上传（data URL）；粘贴 URL 文本只是普通文字，模型当文本看。`@引用` 只索引本地 `files`。（`resolve_reference_images` 虽对 http(s) 透传，但聊天输入无法把链接放进 `files`，这条路径基本用不到。）
- 自定义图床无法加额外表单字段 / 签名——遇到这类图床需扩展 `upload_custom`。

### 12.7 `upload_image` 内置工具

图床上传已从"隐式解析阶段"提升为**内置工具**：

- 注册在 `tools.rs::builtin_tools()`，`run_builtin` 增加 `"upload_image"` 分发。
- **从 `builtin_tool_specs()` 过滤掉**——模型不可见。原因与 §13 同理：模型手里没有真实可填的
  图片地址，暴露只会诱导它填出语法合法但无法下载的假 URL。
- 由 `resolve_reference_images` 在需要时**按需自动调用**，是系统级公共设施，**不与任何工具强绑定**。
- 自带 start / done / error 步骤记录：图床名、待上传数量与摘要、解析出的公网 URL、耗时。
- 返回 JSON：`{"urls":[...]}`（与入参 `images` 同序）或 `{"error":"..."}`。

> **实现注意**：不能直接经 `run_builtin` 分发调用。`run_builtin` 是单个 async fn 且包含全部分支，
> 从 `resolve_reference_images` 调它会让编译器看到"上传 → 生图/生视频 → 回到解析"的异步递归环
> （`error[E0733]: recursion in an async fn requires boxing`）。
> 故直接调用 `tools::upload_image_tool(app, &args)`。

**判定的唯一标准**：是否使用图床 = **有没有真的调用图床发送图片**。
过程里有没有 `upload_image` 这一步，就是事实本身；不存在 `host_used` 之类的推断标志
（旧的 `host_used` / `phase:"uploaded"` 已全部删除）。

### 12.8 图床预设（独立的 JSON 配置文件）

新增图床要手填 7 项，换台电脑就得重填一遍。预设解决这个问题，但**不是用硬编码分支**
（旧版 `kind=imgbb` 那种写法，加一个图床要改代码重新构建），而是用一个**独立的 JSON 配置文件**。

**核心原则：预设只是"填表辅助"，不改存储结构。** 选定预设后生成的依然是一份普通的
`ImageHostConfig`（7 个字段被自动填好）。于是老配置、上传逻辑、备份、导出全部不受影响。

**两个来源，外置覆盖内置**

| 来源 | 位置 | 改它要不要重新构建 | 备份 |
|---|---|---|---|
| 内置 | `src-tauri/src/presets/image_hosts.json`，`include_str!` 编进 exe | 要 | 不需要（在 exe 里） |
| 外置 | `<data_dir>/image_hosts.presets.json` | 不要（改完重启） | ✅ 已纳入 `create_backup` |

外置与内置 **id 相同时外置覆盖内置** —— 于是"内置某条对不上"这件事用户自己就能修，不必动代码。
内置存在的意义是"换台电脑开箱就有 ImgBB 可点"。

**格式**（`PresetFile` / `ImageHostPreset`，见 `presets.rs`）

```json
{
  "version": 1,
  "presets": [
    {
      "id": "imgbb",
      "name": "ImgBB",
      "endpoint": "https://api.imgbb.com/1/upload",
      "file_field": "image",
      "url_path": "data.url",
      "auth_header": "query:key",
      "expiration_default": 0,
      "endpoint_user_input": false,
      "endpoint_hint": "",
      "key_hint": "免费 key：在 https://api.imgbb.com/ 注册后获取"
    }
  ]
}
```

- `auth_header` 的空值语义与 `ImageHostConfig` 一致：空 = `Authorization: Bearer <key>`。
- `endpoint_user_input: true` 表示端点得用户自己填（自建图床，域名人人不同）。
  选它时端点留空，界面用 `endpoint_hint` 提示。
- 已内置：**ImgBB** / **兰空 Lsky Pro（自建）**。ImgBB 那组值就是旧版 `kind=imgbb` 展开的
  那套（见 `config.rs::migrate_legacy_image_host`），可信。

> **不要再加 SM.MS**：它早已停服，官方转向 **S.EE（付费）**。
> 当初按公开 API 惯例填过一条 `smms` 预设，但那组值从未实测、服务本身也已不在，故已删除。
> 若哪天要用 S.EE，请**在外置文件里自己加一条**（付费服务的字段名与鉴权以官方当期文档为准，
> 不适合写进随 exe 分发的内置清单）。

**加载与失败处理**（`presets.rs::load`）

- 内置解析失败、外置文件损坏 → 只记日志并当作"没有预设"，**绝不阻断启动**。
- 外置走 `persist::load_json`：剥 BOM + 坏档另存 `.corrupt.<ts>.json`。不存在/空 = 没有外置预设。
- 缺 `id` 或 `name` 的条目直接丢弃（手写 JSON 最容易漏这两项）。
- 命令 `list_image_host_presets` 返回 `{ presets, external_path }`；前端拿到空数组
  就自然回到"手填 7 项"的老路径。

**前端**（`HostsSection.tsx`）

点「+ 新增图床」→ 预设非空时先弹类型选择 → 选定后生成一张已预填的卡片（通常只需填 Key）；
始终保留「自定义（手填）」入口。字段提示按 endpoint / name **反查**预设，
所以以前手填的图床打开编辑时也能看到同样的提示，不需要记住"刚才选了哪个"。

---

## 13. 消息记录模块（Turn 体块模型）

会话记录**不再是一条条扁平消息**，而是由「轮次（Turn）」组成的列表。一轮对话 = 一个**体块**，固定三层。该模块是后续**导出知识库**的基础，改动前请先读完本节。

### 13.1 为什么要改成体块模型

旧模型是 `Conversation.messages: Vec<Message>`，用 `role`（user / assistant / process / error / divider）区分，一轮对话被拆成数组里散落的 3~4 条独立消息。由此产生三类问题：

1. **顺序靠写入时机拼出来**：不同模式的 append 次序不同（后端写 user+assistant、前端写 process/media），异步事件稍有变化就错位——表现为「生成的图片跑到用户消息上方」。
2. **保存流程四分五裂**：落库入口散在 `send()` / `onMedia` / `onVideoResult` / `onDone` 且带模式分支，漏一处该模式记录就丢——「手动绘图记录丢、Agent 记录也丢」都源于此。
3. **过程记录靠字段猜来源**：`process` 与手动链路用 `isGenStep()` 按字段名（有无 `arguments`、是否 `generate_` 前缀）猜，猜错就渲染错。

体块模型把顺序**交给结构保证**，从根上消除这三类问题。

### 13.2 数据模型（三层）

```
Turn（一轮 = 一个体块）
├─ 第 1 层 user     TurnUser   用户输入            各模式一致
├─ 第 2 层 process  Process    过程步骤 + 总耗时    各模式一致
└─ 第 3 层 outs     Out[]      输出结果数组        因情况而异
```

**关键约束**：`outs` 是 `Turn` 的一个字段，渲染时整块排在 `process` 之后，**结构上不可能有输出跑到输入之前**。`process` **恒存在**（无工具调用时 `steps` 为空数组），空则**不渲染**但记录保留——用于导出时判断「这轮没调工具」。

后端定义（`src-tauri/src/store.rs`）：

```rust
pub struct Turn {
    pub id: String,          // new_id("t")，稳定唯一
    pub created_at: i64,     // 上下文切断按它判定
    pub mode: String,        // chat | image | video（触发时的模式）
    pub user: TurnUser,      // { text, images?, mode, params? }
    pub process: Process,    // { steps: Vec<Step>, total_ms: u64 }
    pub outs: Vec<Out>,
}

pub struct Step {
    pub id: String,
    pub name: String,
    pub source: String,      // "agent"（模型自主调用）| "manual"（手动链路）
    pub phase: String,       // start | done | error（`uploaded` 阶段已随图床工具化移除）
    pub ms: Option<u64>,
    pub args: Option<Value>, // 入参（图片已脱敏为摘要）
    pub result: Option<String>,
    pub error: Option<String>,
}

pub struct Out {
    pub kind: String,        // text | image | video | error
    pub text: Option<String>,
    pub media: Option<Value>,// MediaResult
    pub usage: Option<Value>,// { elapsedMs, promptTokens, completionTokens, totalTokens }
    pub error: Option<String>,
}
```

前端同名定义在 `src/lib/api.ts`（`Turn` / `Step` / `Out` / `Process` / `TurnUser` / `UsageOut`）。

`Conversation` 结构：

```rust
pub struct Conversation {
    pub id: String,
    pub title: String,
    pub system_prompt: String,
    pub turns: Vec<Turn>,
    pub context_cleared_at: Option<i64>,  // 取代旧的 divider 消息
    /// 早期轮次的**压缩摘要**（阶段 2 会话内压缩），见 §13.11。
    /// 这两个字段跟着 body 一起落库——否则重启后压缩状态丢失，会重新压一遍。
    pub summary: Option<String>,          // 摘要正文
    pub summarized_upto: Option<i64>,     // 早于该时刻的轮次已被 summary 取代
    pub messages: Vec<LegacyMessage>,     // 仅用于迁移，迁移后清空
    pub created_at: i64,
    pub updated_at: i64,
}
```

### 13.3 统一写入流程（四个入口，所有模式共用）

```
1. createTurn    写第 1 层（用户输入）→ 返回 turnId
2. appendStep    写第 2 层（过程步骤，每阶段一行）
3. addOut        写第 3 层（产出，按产出顺序追加）
4. finalizeTurn  收尾（本轮过程总耗时）
```

**一律按 `turnId` 定点写入对应层，绝不按数组位置 append**，因此顺序由结构保证。四种模式（对话 / Agent / 绘图 / 视频）走**完全相同**的四步。

前端对应 `ChatView.tsx` 里的 `pushStep` / `pushOut`（本地展示与落库是同一份数据 —— 满足「显示过的都该被保存」）；后端对应 `create_turn` / `append_step` / `add_out` / `finalize_turn`。

重新生成用 `reset_turn` **定点清空该轮的第 2、3 层**（第 1 层用户输入保留），不再用数组截断，因此不会跨轮累积、也不会把残留产出留在错误位置。

### 13.4 事件 → 层的映射（两种模式已归一）

同一次生图在两种模式下走的是**同一条内置链路**（`do_generate_image`），因此过程显示也统一为三阶段：

| 事件 | 来源 | 落到哪一层 |
|---|---|---|
| `chat://chunk` / `video://progress` | 流式正文 | 第 3 层（流式期间暂存在 `streamText`，`onDone` 时正式写入 `outs`） |
| `chat://media` | **Agent 生图工具产出** | 第 3 层 `{kind:'image'}` |
| `video://result` | 手动视频产出 | 第 3 层 `{kind:'video'}` |
| `step://event` | 统一过程步骤（`source` = agent / manual） | 第 2 层 `process.steps` |
| `chat://usage` | 用量 | 随正文一起进第 3 层的 `usage` |

**去重规则（重要）**：Agent 调 `generate_*` 时，后端会**同时**发 `chat://tool` 与内置链路的 `gen://step`。两者都记就重复了。规则放在 `pushStep`：

- `generate_*` 的工具级 `start` **不占位**（由 gen 三阶段统一呈现）；
- 工具级 `done` 若本轮已有 `gen` 记录则**跳过**；
- 若一个 `gen` 记录都没有（如缺 prompt 直接失败），仍补一条，**避免记录丢失**。

`renderStep` 只有一个实现，**纯按 `phase` 渲染**，缺失字段自动跳过；入参优先用结构化字段（prompt / size / params / 参考图 / 首末帧），没有则退回原始 `arguments`。

### 13.5 触发来源的区分

显示样式统一后，靠折叠标题栏的**徽标**区分是谁发起的（按 `turn.mode` 判定，不是按 `step.source`）：

- `chat` → 蓝色「模型自主调用」
- `image` / `video` → 绿色「手动生成」

样式类：`.conv-process-tag` / `.by-agent` / `.by-manual`（`src/styles.css`）。

### 13.6 上下文切断

`clear_conversation` 不再往消息流里插 `divider`，而是写 `conversation.context_cleared_at = now_ms()`。

- 喂给模型的上下文（`lib.rs::build_prior`）只取 `created_at >= context_cleared_at` 的轮次；
- 记录本身**保留**（便于导出知识库），只是前端不再显示；
- 聊天区在切断后的第一轮上方画出「上下文已清空」分隔线。

### 13.7 喂给模型的上下文

`build_prior(c, exclude_turn)` 只取**每轮的第 1 层（用户输入）+ 第 3 层里的 `text` 产出**：

- **第 2 层过程步骤绝不进 messages** —— 否则 provider 会因 `unknown variant process` 直接 400；
- 媒体产出 / 错误产出也不进（空 assistant 消息是噪音）；
- `exclude_turn` 用于排除「正在生成的这一轮」，避免把它的旧产出喂回去。

`send_message` 与 `regenerate_chat` 都用它，`regenerate` 时再单独补上本轮用户输入。

### 13.8 旧数据迁移

`store.rs::load_all` 在加载时检查：若 `turns` 为空且 `messages` 非空，则调 `migrate_messages` 迁移，随后 `messages.clear()` 并**回写一次**。

迁移规则：遇到 `user` 开一个新 Turn，其后到下一个 `user` 之间的 `process` / `assistant` / `error` 归入该轮的对应层；`divider` 忽略（已被 `context_cleared_at` 取代）。错序的历史数据在分组时**自动归位**。

步骤来源判定：旧步骤带 `arguments` → `agent`，否则 → `manual`。

### 13.9 已知约定与坑

- **`chat://media` 在 `tools.rs::generate_image_tool` 发射**（不是 `lib.rs`）。曾误判为「没人发射」而删掉监听，导致 Agent 模式不显示图片。改这块务必先全仓搜事件名。
- **`procMsRef` 只在真正落库的步骤上累加**。被去重跳过的步骤若也计 ms，会与 gen 的耗时重复计算。
- **`activeStepsRef` 是本轮步骤的同步镜像**。去重判断需要可靠读取「当前已有哪些步骤」，不能写在 `setTurns` 的更新函数里（React 可能延迟或重复调用，副作用不可靠）。开新一轮时必须重置。
- **开轮时机**：`create_turn` 必须在任何异步生成调用**之前**完成，`activeTurnIdRef` 才能被事件回调正确使用。
- **`streamText` 有 ref 镜像**（`streamTextRef`），供 `onDone` 读取最新累积值，避免渲染批次导致读到旧值。
- 历史检索工具（`tools.rs` 里的会话搜索）按轮次遍历第 1 层 + 第 3 层文本产出。

### 13.10 导出知识库（✅ 已实现）

每一轮自包含（`user` + `process` + `outs` + `usage` + 时间戳 + `mode`），导出只需遍历 `turns`，
无需再推断顺序——这条设计判断已被验证成立。

实现：
- `store.rs::to_markdown(conv)`：一条对话 → Markdown（标题 / ID / 创建更新时间 / 系统提示词 /
  每轮的「我」与「助手」原文 / **工具调用记录**）。媒体只留占位。
- 命令 `export_conversations(dir)`：全部对话导出到指定目录，文件名 `001-标题.md`（带序号便于排序）。
- 入口：设置 → 数据存储 → 「导出对话（Markdown）」。

注意事项：
- 导出**要含工具调用记录**（与检索相反）——导出是一次性档案给人看，不存在"淹没检索"的问题。
- 调用记录需 `start`/`done` **配对合并**（`store::merge_steps`）：入参只写在 `start` 上，
  只留 `done` 会把参数全丢掉。

仍未做（可选）：`schemaVersion` 字段（当前未加，暂无导入侧故无破坏风险）。

### 13.11 会话内压缩 与 历史检索（现状）

**会话内压缩**（Agent 记忆 阶段 2，✅ 已实现）：

- `lib.rs::maybe_compress` 在**每轮写完后**判断一次：未压缩部分 > 24 轮才触发，保留最近 8 轮完整。
- 压完把 `summarized_upto` 前移并记录 `summary`，**之后不再重复压同一段**（所以是一次性成本）。
- `build_prior` 里：`summarized > cleared` 时，摘要作为一条 system 消息插在最前，且不早于压缩点的轮次不再逐轮展开。
- 与「清空上下文」是两回事：清空是**用户主动丢弃**（写 `context_cleared_at`）；压缩是**自动行为**，记录一条不少。

**历史检索**（阶段 1，✅ 已实现，**但不用全文索引**）：

早期做过 FTS5（含 `trigram` 与 `unicode61` 两种 tokenizer），**实测对中文完全无效**：索引是满的，
`MATCH '查询一下有关电影'`、`'你好'` 一律 0 条——trigram 只把 ASCII 当词元、中文被当分隔符整体丢弃；
unicode61 则把整句合并成一个 token，搜词搜不到。真要可用得自己做 CJK 二元组再喂 unicode61，
代价是多存一份约 2 倍体积的派生文本。

结论是**这两处改造已被回退**：
- `conversations_fts` 表在 `db.rs::setup` 里 `DROP TABLE IF EXISTS`（留着只占空间）；
- 检索改走 `LIKE '%词%'` 全表扫描 + 多词 AND 叠加：本地应用数据量有限，毫秒级，且天然支持中文与单字查询，正确性最高。

> 因此 **不存在"可重建的全文索引"这个派生物**（早期 README 写过，现已更正）。
> 当前唯一的"派生物"只有上面那段会话摘要，而它存在 `conversations` 表的 body 里。
> 推理依据完整写在 `db.rs` 文件头部注释里，改动这块前请先读它。

### 13.12 备份（一键）—— 与「导出对话」是两件事

设置 → 数据存储 → **创建备份**。它把下面这些**原样**拷进 `<选中的目录>/quickai-backup-<时间戳>/`：

| 内容 | 说明 |
|---|---|
| `conversations.db` | 全部对话（含过程与产出）。**唯一、不可重建** |
| `config.json` | 服务 / API Key / 能力槽 / 窗口几何。**含明文 API Key，别随手分享** |
| `skills/` | 技能（没用过就没有这个目录，跳过不报错） |
| `prompts/` | 提示词模板（同上） |
| `备份说明.txt` | 自动生成：包含清单、数据目录的实际路径、恢复步骤与注意事项 |

**两个关键设计**

1. **拷贝前先 `db::checkpoint()`**（`PRAGMA wal_checkpoint(TRUNCATE)`）。
   未落盘的提交还留在 `-wal` 里，只拷主库会漏掉最后一段对话；
   checkpoint 之后单个 `conversations.db` 就是完整的，**不必再拷 `-wal` / `-shm`**。
   这也是它比外部脚本可靠的地方——脚本做不到 checkpoint，只能连三个文件一起拷，或者要求用户先退出应用。
2. **恢复故意不做成自动命令**。恢复是覆盖式的破坏性操作，一年用不上一两次，
   让人按「备份说明.txt」手动把文件拷回数据目录更安全，也免得一个按钮误触发把现有数据顶掉。

**与「导出对话（Markdown）」的区别**（两者并存，互不替代）：

| | 导出 Markdown | 备份 |
|---|---|---|
| 用途 | 给人看 / 当知识库交给别的工具 | 可恢复的副本 |
| 完整性 | 有损：媒体只留占位、过程步骤已合并 | 原样 |
| 能否回到应用 | **不能** | 能，放回数据目录即照常读写 |
| 含设置 / 技能 / 提示词 | 不含 | 含 |

**不在备份里**：`plugins/`（约 9386 个文件 / 181 MB，含 embeddable Python 与 SearXNG）。
体积大，但**全部可从官方重新获取**——在 `plugins/web-tool/` 下跑一次 `setup.bat` 即可完整重建，
不需要记任何链接（三个来源：python.org 的 embeddable 包、bootstrap.pypa.io、PyPI 的 searxng）。
唯一需要保留的是调过的 SearXNG 配置，已作为 **`searxng.settings.yml`** 入库，
`setup.bat` 最后一步会把它放回运行位置。详见 `plugins/web-tool/README.md` §10。

---

## 14. 工具调用记录的修正（本轮）

本章记录"生成流程本身没问题、但**记录失真**"的一类缺陷。详细排查过程见
`docs/图床参数化与上传工具改造记录.md`。

> 前提认知：Agent 只存在于对话模式，但**对话模式"关闭图床"只影响记录语义，管不到生成过程**。
> Agent 调视频工具时生效模式是视频，应按视频模式的参数决定是否上传。

### 14.1 视频过程缺少 `done` 步骤（手动与 Agent 都缺）

- **现象**：过程栏只有 `generate_video · start入参`，没有 `done`。
- **根因**：`do_generate_video` 三条分支原本都是**先** `video://result`、**后** `gen://step done`。
  而 `onVideoResult` 处理完会 `activeTurnIdRef.current = null` 收尾；
  紧随其后到达的 `done` 在 `pushStep` 里因 `if (!id) return` 被**丢弃**，既不进状态也不落库。
  手动与 Agent 共用同一函数，故都缺。
- **为什么生图不受影响**：生图 `done` 在 `do_generate_image` 内部发射，`chat://media`
  是其返回之后才发射的——顺序相反，`done` 先到，不会被后续事件清 id。
- **修复**：三条分支统一**先 `gen://step done`、后 `video://result`**。

### 14.2 视频过程显示"像生图"

- **现象**：视频步骤与生图高度同形（`prompt + 参考图`），缺少视频语义。
- **修复**：`do_generate_video` 的 `start` 事件改为携带结构化 `mode` / `size` / `seconds`；
  `renderStep` 增加视频分支，渲染【文生 / 参考生 / 首尾帧】 + 分辨率 + 时长。
  标题**仍用工具原名** `generate_video`（生图侧是 `generate_image`，不引入"视频生成"之类新词）。
- `params` 解析需兼容两种键名：Agent 填 `size`/`seconds`，界面填 `resolutionP`/`seconds`。

### 14.3 `upload_image` 的 `done` 只显示 `url`

- **根因**：`imgTag` 只拼 `kind` + `len`，从不使用 `preview`；而 `img_summary` 对公网 URL
  的摘要是 `{kind:"url", preview}`，**没有 `len`** → 只剩 `url`。
  （data URL 摘要带 `len`，所以 `start` 显示 `data(2229KB)` 正常。）
- **修复**：`imgTag` 在无 `len` 时回退显示 `preview`（真实链接）。

### 14.4 视频 `done` 恒为 `0ms`

- **根因**：三条 `done` 分支的 `gen://step` **都没带 `ms`**（生图的 `done` 是带的），
  前端 `${s.ms ?? 0}ms` 回落到 0；且视频侧没有覆盖"提交 + 轮询 + 下载"的计时起点。
- **修复**：在 `provider::generate_video` 之前建立 `started`，三条 done 统一带 `"ms"`。
  该起点在**图床上传之后**，故与 `upload_image` 的耗时不重复计算。

### 14.5 本轮教训（下次直接看这里）

1. **事件顺序会决定记录能否留住**：任何"产出类事件"若会触发前端收尾（清 `activeTurnIdRef`），
   必须排在过程步骤事件**之后**发射。
2. **不要用配置标志推断事实**：`host_used` 那类"先查配置再猜"的标志，本质是用**原因**冒充**结果**。
   判据应回到"这次到底有没有真的调用"。
3. **展示摘要要包含真正的内容**：`imgTag` 只输出 `kind` 会在无 `len` 时退化成无信息量的标签。

---

## 16. 测试

`scripts\test.cmd` 一次跑完两边；也可以单独跑：

```powershell
pnpm test                                   # vitest：src/lib/commands.test.ts
cargo test --manifest-path src-tauri/Cargo.toml --lib
npx tsc --noEmit                            # 类型检查（vite build 不做，必须单独跑）
```

### 为什么只测纯函数

本项目没有引入测试框架的历史包袱（也不打算为覆盖率而测）。当前这 14 个用例
针对的是同一类风险：**改坏了不会报错、界面照常渲染，但行为悄悄漂移**。
UI、窗口几何、网络调用这些必须靠人点，不适合在这里测。

| 用例 | 锁住什么 |
|---|---|
| `commands.test.ts` → `getAtToken` | `@` 引用菜单的**触发时机**（`@` 后已有数字不弹、光标右侧紧邻数字不弹）。这条规则当年是为了堵住两个危险入口才定的 |
| `commands.test.ts` → `parseInput` | `/` 命令剥离与模式解析、`@N` 去重、用户技能并入命令表 |
| `store.rs` → `merge_steps` | 导出时 start/done **配对合并**：入参只写在 start 上，只留 done 会丢参数；孤立的 start 必须保留（phase 仍是 start） |
| `config.rs` → `tool_limits` | `timeout_secs = 0` 与留空同义（都是不限）；`retries` 封顶 10 |

### 三条约定

1. **新加的纯函数规则，配一个用例**——尤其是那些"靠注释才记得住"的语义。
2. **修了静默退化的 bug，补一个用例**——比如窗口几何那次，如果有断言就不会拖这么久。
3. `tsc --noEmit` 必须保持 0 错误；`check.cmd` 只保证"能编译"，类型要单独跑才作数。

> 历史遗留（已修）：`SidebarFloat` 这个类型**从未在 `api.ts` 里定义过**，
> 却被 `App.tsx` 与 `FloatSidebarToggle.tsx` import。vite build 不做类型检查，
> 所以一直没暴露——`tsc` 一跑就是 2 个错误。现在已补上定义并把 `side`
> 收窄成 `'left' | 'right'`，`App.tsx` 读取时归一一次。

---

## 15. 工具安全：结果截断 与 危险工具审批

这两个缺口是"联网工具不敢常开"的直接原因（`agent.md` §5 的第 ⑧⑨ 条），
2026-10-13 补齐。两者都做成**逐工具可配**，沿用 §8.2 那套声明式思路：
核心不认识任何具体工具，只是按 `tool_cfg` 里的键值对行事。

### 15.1 工具结果截断

**问题**：`run_tool` 原来把插件返回的 `content` **原样**回填进 `messages`。
抓网页这类工具动辄几万字符，一次调用就能挤掉真正的对话内容，
并且**之后每一轮**都要带着它，token 用量失控。

**实现**（`lib.rs::truncate_tool_result`）：

- 在 `run_conversation` 里**拿到结果后、回填前**截断——
  放在 `emit_step` 之前，所以**过程记录与喂给模型的是同一份**，
  不会出现"界面显示全文、模型只看到一半"的错觉。
- **保留头尾并明示**：前 70% + 后 30%，中间插入
  `…（结果过长已截断：原文 N 字符，保留前 X 与后 Y 字符）…`。
  只留头部会让模型以为内容就这些（长文的结论常在末尾）；
  悄悄丢掉又不告诉它，它会按"返回很短"去理解——两头都会导致编造。
- 逐工具可配：`tool_cfg["<source>/<name>"].max_result_chars`，**0 = 不限**；
  未配置时用 `DEFAULT_MAX_RESULT_CHARS = 12000`。
  定这个数的依据：联网插件自身已在 4000 字符处截断，正常调用碰不到这条线，
  它是给"插件没做截断 / 抓到异常巨大的页面"兜底的。

### 15.2 危险工具审批

**问题**：联网工具会无提示访问任意 URL。模型一旦被提示词带偏，
抓什么、发到哪儿，用户完全不知情。

**流程**：

```
模型发起 tool_call
  → 后端检查该工具是否勾了「调用前征求确认」
     → 是：emit tool://approve {id, name, arguments}，挂起等待（此时还没执行任何东西）
          → 前端弹窗：工具名 + 格式化后的入参 + 「拒绝 / 允许执行」
          → invoke approve_tool(id, ok)
     → 收到 true 才真正执行；false 或超时 → 不执行
```

**四条设计约束**：

1. **默认安全**：不回话、弹窗被关掉、超过 **120 秒**，一律按**拒绝**处理。
   宁可让这一次调用失败，也不能在用户不知情时执行。
2. **先弹后做**：审批在 `emit_step("start")` 之后、真正调用**之前**，
   界面上能看到"正在等你确认"，而不是执行完了再问。
3. **拒绝是有意义的结果**：被拒时回填给模型的是
   「用户拒绝执行工具 X。请不要重试…」——它会据此改口向用户说明，
   而不是原地重试或编造一个结果。
4. **请求用一次性通道配对**（`tokio::sync::oneshot` + 自增 id），
   不会串到别的调用上；超时后清除残留，前端再回话也无人接收。

**默认不开启**：`require_approval` 默认 false，保留既有体验。
需要用户在设置 → 工具 → 展开某个工具 → 勾选「调用前征求确认」。
建议至少给 `web_fetch`（会抓任意 URL）打开。

### 15.3 相关代码

| 位置 | 作用 |
|---|---|
| `lib.rs::core_tool_fields` | 两个新字段的声明（设置页据此渲染，插件工具与内置通用） |
| `lib.rs::truncate_tool_result` / `tool_max_chars` | 截断与上限读取 |
| `lib.rs::request_approval` / `approve_tool` | 审批等待与答复 |
| `AppState.approvals` / `approval_seq` | 待审批请求表与 id 序号 |
| `api.ts::onToolApprove` / `approveTool` | 前端订阅与答复 |
| `ChatView.tsx` 的 `approveReq` 状态与弹窗 | UI（`.approve-mask` / `.approve-box` 见 `styles.css`） |

use crate::persist;
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;
use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Manager};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderConfig {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub api_key: String,
    pub capabilities: Vec<String>,
}

/// 系统提示词模板（可复用库）。与对话解耦：从库「加载」某条时，是把其 content
/// 复制进对应会话的 `system_prompt` 快照（v1 不存引用，模板被改/删不影响已加载会话）。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct PromptTemplate {
    /// 稳定 ID
    pub id: String,
    /// 展示名
    pub name: String,
    /// 提示词正文
    pub content: String,
    /// 创建时间（UNIX 毫秒）
    pub created_at: i64,
    /// 更新时间（UNIX 毫秒）
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SlotRef {
    pub provider_id: String,
    pub model: String,
    /// 可选：自定义接口路径。视频各家差异大，猜不准时在这里指定，如 `/videos`
    pub endpoint: Option<String>,
    /// 可选：附加请求参数（JSON 字符串），会合并进请求体。
    /// 用于各家服务的特殊字段，如 Agnes 的 `{"mode":"ti2vid"}`
    pub params: Option<String>,
}

/// 一个能力（对话/视觉/绘画/视频/向量）可以配置多个模型，使用时快速切换。
/// `slots` 是候选列表，`active` 是当前选中的下标。
#[derive(Debug, Clone, Serialize, Default)]
pub struct Capability {
    pub slots: Vec<SlotRef>,
    pub active: usize,
}

impl Capability {
    /// 当前生效的模型；下标越界时退回第一个
    pub fn current(&self) -> Option<&SlotRef> {
        if self.slots.is_empty() {
            return None
        }
        self.slots.get(self.active).or_else(|| self.slots.first())
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }
}

/// 反序列化兼容两种格式：
/// - 新格式 `{ "slots": [...], "active": 0 }`
/// - 旧格式 单个 `{ "provider_id": ..., "model": ... }`（自动升级为单元素列表）
/// - `null` / 缺失 → 空
impl<'de> Deserialize<'de> for Capability {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let v = serde_json::Value::deserialize(deserializer)?;

        if let Some(slots) = v.get("slots") {
            let slots: Vec<SlotRef> = serde_json::from_value(slots.clone()).unwrap_or_default();
            let active = v.get("active").and_then(|a| a.as_u64()).unwrap_or(0) as usize;
            return Ok(Capability { slots, active })
        }

        if v.get("provider_id").is_some() {
            if let Ok(s) = serde_json::from_value::<SlotRef>(v) {
                return Ok(Capability { slots: vec![s], active: 0 })
            }
        }

        Ok(Capability::default())
    }
}

/// 能力槽名字的**唯一登记处**。
///
/// 新增一个能力槽要动四处，按这个顺序改：
///   ① `AppConfig` 加字段（`chat` / `vision` / ... 之一）
///   ② 本常量加一个名字
///   ③ `all_caps()` 加一项
///   ④ 前端 `SettingsView` 的 `ALL_CAPS` 加一项，并补一行 `slotEditor(...)`
///
/// 校验插件声明（`plugin.rs::scan`）也以这里为准 —— 于是"新增能力槽"这件事
/// **不需要改任何校验代码**：老 exe 遇到声明了新能力的插件也只会警告，不会判死。
pub const CAP_KEYS: &[&str] = &["chat", "vision", "image", "video", "embedding"];

/// 是否已知的能力槽名。插件声明的取值不在这里时会被记一条警告（但不阻断）。
pub fn is_cap_key(k: &str) -> bool {
    CAP_KEYS.contains(&k)
}

/// 公网图床：把本地参考图（data URL / 本地路径）上传成可被第三方服务
/// 公开访问的 URL。Agnes 视频等接口要求参考图是公网 URL，不接受 base64/data URL。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ImageHostConfig {
    /// 唯一 ID（用于列表管理、升级迁移）
    pub id: String,
    /// 展示名（如 "我的 ImgBB"）
    pub name: String,
    /// 上传接口地址（完整 URL，必填）
    pub endpoint: String,
    /// API Key / Token 等凭证（imgbb 必填；custom 可选，取决于你的图床）
    pub api_key: String,
    /// 自定义图床：multipart 中文件字段名（默认 image）
    pub file_field: String,
    /// 自定义图床：响应 JSON 里取 URL 的点分隔路径（默认 data.url）
    pub url_path: String,
    /// 自定义图床：鉴权方式。空 = `Authorization: Bearer <key>`；
    /// `header:NAME` = 用 NAME 头传 key；`query:NAME` = 用 NAME 查询参数传 key
    pub auth_header: String,
    /// ImgBB 自动删除（秒）。0 = 不启用；范围 60-15552000（3600 = 1 小时）
    pub expiration: u32,
}

/// Agent（工具调用）设置：控制要不要向模型声明工具、以及怎么声明。
/// 核心依旧只做「透传 + 路由」，这里只是决定透传的开关与策略。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentConfig {
    /// 总开关：false 时完全不声明任何工具（等价于纯对话）
    pub enabled: bool,
    /// 透传给模型的 tool_choice：auto（模型自决）/ required（强制先调工具）/ none（不给工具）
    pub tool_choice: String,
    /// 单次对话最多跑几轮工具循环（防死循环）
    pub max_rounds: u32,
    /// 是否允许 Agent 检索**历史对话**（`search_conversations`）。
    /// 默认关闭：跨会话读取属于隐私敏感能力，必须由用户显式开启。
    /// 一期只给"读"，不给"写"（没有让 Agent 自己写记忆的工具）。
    pub memory: bool,
    /// 请求模型返回思考过程（GLM 系服务需显式 thinking 参数才会回 reasoning_content，
    /// §13.9）。默认关：不支持该参数的服务可能 400；要思考显示就开它。
    pub request_thinking: bool,
    /// 单次请求的输出 token 上限（§13.13）：0 = 不传（用服务默认）。
    /// 大文件 write_file 的参数动辄几千 token，服务默认上限（常见 4k）会把参数
    /// 流式截断成半截 JSON——done 阶段「参数不完整」失败的根源。建议设 16384。
    pub max_output_tokens: u64,
    /// 同时在跑的 LLM 请求上限（§16.4）：免费 API 的并发上限常见 1-2，
    /// 多路 spawn 并发时按在途数限流——设 1 = 完全串行（最稳，推荐免费 API）。
    /// 改动后重启生效。
    pub max_concurrent_llm: u32,
    /// 轮内服务错误（429/5xx/网络超时）的自动续接次数（§16.17）：每次续接
    /// 等待退避后重发同一请求，上下文原封不动——任务从断点接着跑。
    /// 0 = 关闭（出错即失败）。参数/鉴权类错误（400/401）不重试。
    pub max_error_retries: u32,
    /// 会话内压缩的**字符预算**（P4 上下文工程，方案 §11.2）：未压缩部分的
    /// 估算 token 超过它即触发压缩（与「轮数超限」任一命中）。
    /// 默认 24000 ≈ 1.6 万 token 量级，给系统提示 / 工具声明 / 保留段留出余量。
    /// config.json 可改；设置页 UI 暂不做（有需求再加）。
    pub context_budget_chars: u64,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            tool_choice: "auto".to_string(),
            // 默认轮数：工具链常常是「定位 → 读 → 改 → 再读验证」这类多步，
            // 6 轮会在任务尚未做完时就耗尽（实测出现 24~28 个工具步骤仍被截断）。
            // 调到 16 以覆盖多步任务；用户仍可在设置页按需调整。
            max_rounds: 16,
            memory: false,
            request_thinking: false,
            max_output_tokens: 0,
            max_concurrent_llm: 2,
            max_error_retries: 3,
            context_budget_chars: 24000,
        }
    }
}

/// 生效模式：决定"这次调用该按哪套参数（含图床）来执行"。
/// 手动 = 当前模式；Agent 调工具 = 被调工具所属的模式（generate_image→绘图，generate_video→视频）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MediaMode {
    /// 对话模式本身不产出媒体，故暂无构造点；保留它是为了"各模式各持一份参数"的模型完整性
    #[allow(dead_code)]
    Chat,
    Image,
    Video,
}

/// 技能：用户用 `/trigger` 触发的**一次性提示词指令**。
///
/// 与系统提示词模板（人设，作用于整个对话）不同——技能是"咒语"，只作用于这一次输入。
/// 因此数据上分开存（技能库在 `skills/` 下的独立文件，不进 AppConfig，见 library.rs）；
/// UI 上并列在侧边栏。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Skill {
    /// 稳定 ID
    pub id: String,
    /// 斜杠触发名（不含斜杠、小写），如 "translate"
    pub trigger: String,
    /// 展示名
    pub name: String,
    /// 说明（/ 菜单里显示）
    pub desc: String,
    /// 技能正文：注入的提示词
    pub content: String,
    /// 执行时切到哪个模式；None = 保持当前模式
    pub mode: Option<MediaMode>,
    /// 参考文件（导入技能包时一并带进来的 `references/` 等内容）。
    /// 主流技能包的正文常要求"去读某个参考文件"，没有它们技能就跑不出结果。
    #[serde(default)]
    pub refs: Vec<SkillRef>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// 技能附带的一个参考文件（保持原路径，便于技能正文里"读 xxx"的指示仍然对得上）
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SkillRef {
    /// 包内相对路径，如 `references/base-en.txt`
    pub path: String,
    pub content: String,
}

/// 各模式各自持有的一份媒体参数（目前只有图床，后续可扩展分辨率/比例/时长等）。
/// 图床不是任何模式的固有属性，而是与其它参数同类的可配置项：
/// - `None`   = 未设置，走该模式的默认策略；
/// - `Some("")    ` = 用户显式设为"不使用"；
/// - `Some(id)` = 用户指定用某个图床。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ModeMediaParams {
    pub image_host: Option<String>,
}

/// 按生效模式取出本次该用的图床；取不到（未启用 / 显式不使用 / 无可用图床）则返回 None。
/// 各模式默认策略：对话=不使用，绘图=不使用，视频=使用首个 endpoint 非空的图床。
pub fn image_host_for_mode(cfg: &AppConfig, mode: MediaMode) -> Option<ImageHostConfig> {
    let setting = &cfg.params_for_mode(mode).image_host;
    match setting {
        // 用户显式设置过：空串=不使用，否则找对应且 endpoint 非空的图床
        Some(id) => {
            if id.trim().is_empty() {
                None
            } else {
                cfg.image_hosts
                    .iter()
                    .find(|h| h.id == *id && !h.endpoint.trim().is_empty())
                    .cloned()
            }
        }
        // 未设置 → 走模式默认
        None => match mode {
            MediaMode::Video => cfg
                .image_hosts
                .iter()
                .find(|h| !h.endpoint.trim().is_empty())
                .cloned(),
            MediaMode::Chat | MediaMode::Image => None,
        },
    }
}

/// 悬浮侧边栏开关的吸附位置（仅非常驻的临时弹出模式使用）。
/// side = 贴左 / 贴右；vy = 垂直位置在「安全区」内的比例 [0,1]（0=安全区顶，1=安全区底，不存像素，随窗口缩放自适应）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SidebarFloat {
    pub side: String,
    pub vy: f64,
}

impl Default for SidebarFloat {
    fn default() -> Self {
        Self {
            side: "left".to_string(),
            vy: 0.5,
        }
    }
}

/// 工作空间元数据：用户在左侧「工作空间」Tab 创建 / 管理的一个目录。
/// 单激活模型：同一时刻只有 `AppConfig.active_workspace` 指向的那一个是当前工作空间。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct WorkspaceMeta {
    /// 稳定 id（前端生成，如 crypto.randomUUID()）
    pub id: String,
    /// 展示名（默认 = 文件夹名）
    pub name: String,
    /// 绝对路径
    pub path: String,
    /// 创建时间（ISO 时间戳），可空以兼容旧字段迁移
    pub created_at: Option<String>,
}

/// 主动索引注入配置：把当前工作空间的（有界）文件树快照注入系统提示，
/// 让模型开口前即知结构（见 file_io::workspace_index 与 agent::run_conversation 的注入点）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkspaceIndex {
    /// 是否启用注入
    pub enabled: bool,
    /// 快照最多列出的文件 / 目录条目数（防大仓库撑爆上下文）
    pub max_entries: u32,
    /// 快照最大目录深度
    pub max_depth: u32,
}

impl Default for WorkspaceIndex {
    fn default() -> Self {
        Self {
            enabled: true,
            max_entries: 400,
            max_depth: 6,
        }
    }
}

/// 取当前激活工作空间的路径：在 `workspaces` 中按 `active_workspace` 查找对应项的 `path`。
/// 找不到 / 未激活 / 路径为空 → 返回 `None`（调用方据此提示先设置工作空间）。
/// 这是所有读写入口取「当前工作空间根目录」的唯一函数，避免与旧 `workspace_dir` 字段并存导致状态漂移。
pub fn active_workspace_path(cfg: &AppConfig) -> Option<String> {
    let id = cfg.active_workspace.as_ref()?;
    let ws = cfg.workspaces.iter().find(|w| &w.id == id)?;
    let p = ws.path.trim();
    if p.is_empty() {
        None
    } else {
        Some(p.to_string())
    }
}

/// 插件在设置面板里的配置值（用户在设置面板填的东西）。
/// 它与 API 服务配置同属 APP 的用户配置：统一存 config.json、统一走 config::save（未变不写）。
/// plugin.json 只保留插件自带的声明与默认值（出厂的 command / port / args / config）。
/// 字段用 Option：None 表示「沿用插件自己的默认值」，不产生覆盖。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PluginCfg {
    pub command: Option<String>,
    pub port: Option<u16>,
    pub args: Option<Vec<String>>,
    /// config_ui 里各字段的值（键由插件自己声明，APP 不认识具体含义）
    pub config: HashMap<String, String>,
    pub autostart: Option<bool>,
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub providers: Vec<ProviderConfig>,
    pub chat: Capability,
    pub vision: Capability,
    pub image: Capability,
    pub video: Capability,
    pub embedding: Capability,
    /// 插件的配置值（设置面板内容），key = 插件 id。
    /// 与 API 服务同级：同属 APP 的用户配置 → 同存 config.json、同一套保存逻辑（未变不写）。
    /// 插件目录只放插件本体与它自带的默认值，保存过程全程只读。
    pub plugin_cfg: HashMap<String, PluginCfg>,
    /// 工具的运行参数（超时 / 重试），外层 key = `"<source>/<name>"`，
    /// 与设置页 `ToolInfo.key` 一致（如 `builtin/generate_video`、`plugin:searxng/web_search`），
    /// 避免插件工具与内置工具撞名。
    /// 与 plugin_cfg 同构：核心不认识具体字段，只按 UiField 渲染、按 key 透传。
    #[serde(default)]
    pub tool_cfg: HashMap<String, HashMap<String, Json>>,
    pub hotkey: String,
    /// 应用内快捷键（应用内快捷键设计）：action id → 组合键（"Alt+KeyQ" 格式，
    /// 与全局热键同款 e.code 表示）。缺省键位用前端内置默认，无需每键都存。
    #[serde(default)]
    pub shortcuts: HashMap<String, String>,
    /// 失焦自动隐藏：窗口失去焦点（点击到窗口外）时自动收起，按快捷键再次唤出
    pub auto_hide_on_blur: bool,
    /// 窗口置顶（总是在最前）：开启后即使失焦也不隐藏，可固定在屏幕上
    pub always_on_top: bool,
    /// 对话列表是否常驻（侧边栏与聊天区并排、主窗口外扩 300）
    pub pinned: bool,
    /// 记住的窗口位置/尺寸（基础宽度，不含常驻外扩的 300）。None 表示未记录，由窗口居中。
    pub win_x: Option<i32>,
    pub win_y: Option<i32>,
    pub win_w: Option<u32>,
    pub win_h: Option<u32>,
    /// 常驻时侧边栏宽度（像素），拖动调宽后记住；None 用默认 300
    pub sidebar_w: Option<u32>,
    /// 右侧面板（设置）是否常驻：与 `pinned` 同一套语义，只是往右外扩
    pub right_pinned: bool,
    /// 右侧面板宽度（像素）；None 用默认 360
    pub right_w: Option<u32>,
    /// 悬浮侧边栏开关的吸附位置（非常驻模式下的临时弹出开关；可拖动换边）
    pub sidebar_float: SidebarFloat,
    /// 窗口是否折叠为极简状态（仅保留输入/输出各一行），类似 Quicker 的翻译小条
    pub collapsed: bool,
    /// 公网图床列表：参考图生视频/生图时把本地图上传成可被服务公开访问的 URL。
    /// 可配多个、分别编辑/删除；实际用哪一个由各模式的 `params_*.image_host` 决定
    /// （见 `image_host_for_mode`），没有全局开关。
    pub image_hosts: Vec<ImageHostConfig>,
    /// 对话模式的媒体参数（图床默认：不使用）
    pub params_chat: ModeMediaParams,
    /// 绘图模式的媒体参数（图床默认：不使用）
    pub params_image: ModeMediaParams,
    /// 视频模式的媒体参数（图床默认：使用首个可用图床）
    pub params_video: ModeMediaParams,
    /// Agent（工具调用）设置：总开关 / tool_choice / 最大轮数
    pub agent: AgentConfig,
    /// 被单独停用的工具名（内置与插件通用）。未列出的工具默认启用。
    pub disabled_tools: Vec<String>,
    // 注意：技能库（skills）与系统提示词模板库（system_prompts）**不在这里**。
    // 它们是用户内容而非设置，体积会随导入的技能包增长，按条目存成独立文件（见 library.rs）。
    // 旧版本的 config.json 里带着这两项，启动时由 migrate_libs_from_config 迁移进库。
    /// 折叠态记住的窗口尺寸（物理像素）；用户自由缩放后下次折叠沿用。None 用默认 460×96
    pub mini_w: Option<u32>,
    pub mini_h: Option<u32>,
    /// 内容库（`conversations.db` + `skills/` + `prompts/`）的存放目录。
    /// `None` = 用 Tauri 的 `app_data_dir`（默认，通常在 C 盘）；用户可改到别的盘，避免数据全挤在 C 盘。
    /// 注意：`config.json` 本身不受它影响，始终留在 `app_data_dir`。
    #[serde(default)]
    pub data_dir: Option<String>,
    /// 工作空间列表：用户在左侧「工作空间」Tab 创建 / 管理的目录集合。
    /// 采用「单激活」模型：同一时刻只有 `active_workspace` 指向的那一个是当前工作空间，
    /// 读写类工具（glob / search_content）以它为根主动扫描，生成物（图片/视频）落进它下面的
    /// images / videos 等子目录（见 `file_io::output_dir_for`）。见 docs/文件读写工具模块设计.md §6。
    /// 真正的持久化在**独立文件 workspaces.json**（由 Tab 独占读写）；
    /// 这里只是 load 时填进来、给前端渲染用的一份内存副本。
    ///
    /// 用 `skip_serializing_if`（空时才省略），**不能**用无条件的 `skip_serializing`：
    /// 后者会在 `get_config` 把配置序列化给前端时一并跳过这两个字段，
    /// 前端收到的 config 里没有工作空间 → Tab 列表渲染成空（这正是踩过的坑）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub workspaces: Vec<WorkspaceMeta>,
    /// 当前激活的工作空间 id（对应 `workspaces` 中的某项）。`None` = 未激活任何工作空间，
    /// 此时 glob / 搜索会提示先设置，生成物回落各自默认目录（如 `app_data_dir/videos`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_workspace: Option<String>,
    /// 主动索引注入配置：工作空间文件树快照注入系统提示的开关与上限
    #[serde(default)]
    pub workspace_index: WorkspaceIndex,
    // 注意：插件自身的配置（启动文件 / 端口 / 启动参数 / 跟随启动 / 是否启用）
    // 属于 APP 的用户配置，统一存在 plugin_cfg（config.json）里；
    // plugin.json 只保留插件自带的默认值，所以插件依旧可以独立拆换。
}

/// 工具键：`<source>/<name>`。设置页与执行侧都用它，保证两边对得上。
pub fn tool_key(source: &str, name: &str) -> String {
    format!("{}/{}", source, name)
}

/// 一个工具的运行时上限。缺字段时回落到内置默认值，保证「留空 = 沿用现状」。
#[derive(Debug, Clone, Copy)]
pub struct ToolLimits {
    /// 单次调用总超时（秒）。`None` = 不限——内置工具（生图/生视频）的现状如此，
    /// 改默认会打断既有的长视频任务，所以只能由用户显式填上才生效。
    pub timeout: Option<u64>,
    /// 连接超时（秒）：独立于总超时，服务端连不上时才能快速失败而不是干等到总超时
    pub connect: u64,
    /// 失败重试次数
    pub retries: u32,
}

impl Default for ToolLimits {
    fn default() -> Self {
        Self {
            timeout: None,
            connect: 10,
            retries: 0,
        }
    }
}

impl AppConfig {
    /// 取某个工具的运行时上限。用户没填的字段一律用默认值。
    pub fn tool_limits(&self, key: &str) -> ToolLimits {
        let mut out = ToolLimits::default();
        let Some(m) = self.tool_cfg.get(key) else {
            return out
        };
        if let Some(v) = m.get("timeout_secs").and_then(|x| x.as_u64()) {
            // 0 视为「不限」，与留空同义，方便用户显式表达
            out.timeout = if v == 0 { None } else { Some(v) };
        }
        if let Some(v) = m.get("connect_timeout_secs").and_then(|x| x.as_u64()) {
            if v > 0 {
                out.connect = v;
            }
        }
        if let Some(v) = m.get("retries").and_then(|x| x.as_u64()) {
            out.retries = v.min(10) as u32;
        }
        out
    }

    /// 五个能力槽，顺序固定：chat / vision / image / video / embedding。
    /// 需要"遍历所有能力"的地方统一用它，不要把五个字段各抄一遍——
    /// 那种抄写曾是三处完全相同的代码，加一个能力就要改三处。
    pub fn all_caps(&self) -> [&Capability; 5] {
        [
            &self.chat,
            &self.vision,
            &self.image,
            &self.video,
            &self.embedding,
        ]
    }

    /// 按生效模式取该模式自己的媒体参数（图床等）。
    /// 三个模式的参数目前是平铺字段，取用**统一走这里**，别处不要再写 if-else 挑字段。
    pub fn params_for_mode(&self, mode: MediaMode) -> &ModeMediaParams {
        match mode {
            MediaMode::Chat => &self.params_chat,
            MediaMode::Image => &self.params_image,
            MediaMode::Video => &self.params_video,
        }
    }

    /// 可变版本：改某个模式的媒体参数
    pub fn params_for_mode_mut(&mut self, mode: MediaMode) -> &mut ModeMediaParams {
        match mode {
            MediaMode::Chat => &mut self.params_chat,
            MediaMode::Image => &mut self.params_image,
            MediaMode::Video => &mut self.params_video,
        }
    }

    /// 找出某 provider 在任意一个能力槽里配置的模型。
    /// 工具型插件（如联网搜索）可能没配模型，返回空串（不影响启动）。
    pub fn model_for(&self, provider_id: &str) -> String {
        self.all_caps()
            .iter()
            .find_map(|cap| {
                cap.slots
                    .iter()
                    .find(|s| s.provider_id == provider_id)
                    .map(|s| s.model.clone())
            })
            .unwrap_or_default()
    }
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            providers: Vec::new(),
            chat: Capability::default(),
            vision: Capability::default(),
            image: Capability::default(),
            video: Capability::default(),
            embedding: Capability::default(),
            plugin_cfg: HashMap::new(),
            tool_cfg: HashMap::new(),
            data_dir: None,
            workspaces: Vec::new(),
            active_workspace: None,
            workspace_index: WorkspaceIndex::default(),
            hotkey: "Alt+Space".to_string(),
            shortcuts: HashMap::new(),
            auto_hide_on_blur: false,
            always_on_top: false,
            pinned: false,
            win_x: None,
            win_y: None,
            win_w: None,
            win_h: None,
            sidebar_w: None,
            right_pinned: false,
            right_w: None,
            sidebar_float: SidebarFloat::default(),
            collapsed: false,
            image_hosts: Vec::new(),
            // 三个模式均为"未设置" → 各自走模式默认策略（对话/绘图不使用，视频使用首个可用图床）
            params_chat: ModeMediaParams::default(),
            params_image: ModeMediaParams::default(),
            params_video: ModeMediaParams::default(),
            agent: AgentConfig::default(),
            disabled_tools: Vec::new(),
            mini_w: None,
            mini_h: None,
        }
    }
}

/// 追加一行运行日志到 `<配置目录>/quickai.log`（与 config.json 同目录）。
/// 存在意义：此前"配置什么时候被谁改了 / 被读成了默认值"完全无法追溯，只能靠猜。
/// 这里把每一次 load（含是否回退默认）与 save（含调用方、providers 数量、能力槽数、窗口尺寸）
/// 都记下来，出问题时直接看这个文件即可定位。时间戳为 UNIX 秒。
pub fn log_line(app: &AppHandle, msg: &str) {
    // 便携模式下日志也跟着走：换台机器排错时，日志得在能拷贝走的那个目录里
    let dir = match home_override() {
        Some(d) => d,
        None => match app.path().app_data_dir() {
            Ok(d) => d,
            Err(_) => return,
        },
    };
    let _ = fs::create_dir_all(&dir);
    let path = dir.join("quickai.log");
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let line = format!("[{}] {}\n", secs, msg);
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = f.write_all(line.as_bytes());
    }
}

/// 数据根目录的**外部覆写**：环境变量 `QUICKAI_HOME`（便携版用）。
///
/// 为什么必须有它：正常安装时配置与数据都在 `app_data_dir`；但便携版要把整个目录
/// （**含 config.json**）放进 U 盘的 `data\`。而"去哪读 config"这件事本身
/// **不能由 config 决定**——那就是鸡生蛋。所以得有外部指定方式。
///
/// 用法：启动脚本里 `set "QUICKAI_HOME=%~dp0data"` 再启动 exe。
/// 优先级：**环境变量 > `AppConfig.data_dir` > `app_data_dir`**。
pub fn home_override() -> Option<PathBuf> {
    let v = std::env::var("QUICKAI_HOME").ok()?;
    let v = v.trim();
    if v.is_empty() {
        return None;
    }
    Some(PathBuf::from(v))
}

/// config.json 的绝对路径。
///
/// **取不到就报错，绝不退化到当前目录**。旧实现是
/// `app_data_dir().unwrap_or_else(|_| PathBuf::from("."))` —— 一旦取不到，
/// 配置就会落到**进程的当前工作目录**。而打包脚本用 `start` 拉起 exe 时
/// 的 CWD 与双击启动并不相同，于是"读"和"写"可能落在两个不同的地方：
/// 表现就是配置莫名其妙"空了"（其实是读到了另一个目录里的空文件）。
/// 宁可启动失败并说清楚，也不能悄悄写错地方。
pub fn config_path(app: &AppHandle) -> Result<PathBuf, String> {
    // 便携版：配置本身也要跟着数据根走，否则 config 仍会写进 %APPDATA%
    if let Some(dir) = home_override() {
        return Ok(dir.join("config.json"));
    }
    match app.path().app_data_dir() {
        Ok(d) => Ok(d.join("config.json")),
        Err(e) => Err(format!(
            "无法确定配置目录（app_data_dir 失败：{}）。\
             已放弃回退到当前工作目录——那会让 config.json 落错地方。",
            e
        )),
    }
}

/// 工作空间独立文件 `workspaces.json` 的路径（与 config.json 同级）。
///
/// 为什么必须独立成一个文件：工作空间由左侧 Tab 独占管理（存在 / 激活），
/// 而设置保存是「整份 AppConfig 覆盖写盘」。两者若共用 config.json，
/// 设置页拿陈旧的 draft 提交就会把 Tab 的工作空间连带冲掉（最初那个 bug 的根因）。
/// 独立之后：设置保存永远碰不到它，Tab 也不再与其它配置共用写盘通道。
fn workspaces_path(app: &AppHandle) -> Result<PathBuf, String> {
    if let Some(dir) = home_override() {
        return Ok(dir.join("workspaces.json"));
    }
    match app.path().app_data_dir() {
        Ok(d) => Ok(d.join("workspaces.json")),
        Err(e) => Err(format!("无法确定工作空间配置目录（app_data_dir 失败：{}）。", e)),
    }
}

/// 工作空间独立文件的磁盘结构：只有「列表 + 激活 id」两项，其它配置一概不混进来。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
struct WorkspacesFile {
    workspaces: Vec<WorkspaceMeta>,
    active_workspace: Option<String>,
}

/// 读工作空间独立文件；不存在 / 损坏 → 空列表 + 未激活（损坏时由 persist 留 .corrupt 副本）。
pub fn load_workspaces(app: &AppHandle) -> (Vec<WorkspaceMeta>, Option<String>) {
    let path = match workspaces_path(app) {
        Ok(p) => p,
        Err(e) => {
            log_line(app, &format!("load_workspaces: 致命 —— {}", e));
            return (Vec::new(), None);
        }
    };
    let loaded = persist::load_json::<WorkspacesFile>(app, &path, "workspaces");
    (loaded.value.workspaces, loaded.value.active_workspace)
}

/// 写工作空间独立文件（原子替换，与 config.json 同一套保护）。**只由 Tab 调用**。
pub fn save_workspaces(
    app: &AppHandle,
    workspaces: &[WorkspaceMeta],
    active_workspace: Option<String>,
) -> std::io::Result<()> {
    let path = match workspaces_path(app) {
        Ok(p) => p,
        Err(e) => {
            log_line(app, &format!("save_workspaces: 致命 —— {} 本次未写盘", e));
            return Err(std::io::Error::new(std::io::ErrorKind::Other, e));
        }
    };
    let wf = WorkspacesFile {
        workspaces: workspaces.to_vec(),
        active_workspace,
    };
    persist::save_json(app, &path, &wf, "workspaces", true)
}

/// 当前 UNIX 秒（日志与备份文件名共用）
fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 旧版本图床是单个 `image_host` 字段；新版改为 `image_hosts` 列表，
/// 用哪一个由各模式的 `params_*.image_host` 决定（没有全局的 active_image_host 了）。
/// 配置升级时若新列表为空但旧字段存在，则把它迁成列表第一项，
/// 避免用户已配好的 ImgBB 等图床在升级后丢失。新版图床为全自定义上传，不再区分内置类型，
/// 故旧 imgbb 字段被展开成通用配置（endpoint / 文件字段 / URL路径 / 鉴权方式）。
fn migrate_legacy_image_host(cfg: &mut AppConfig, raw: &str) {
    if !cfg.image_hosts.is_empty() {
        return;
    }
    let Ok(v) = serde_json::from_str::<serde_json::Value>(raw) else {
        return;
    };
    let Some(h) = v.get("image_host") else {
        return;
    };
    let Some(kind) = h.get("kind").and_then(|k| k.as_str()) else {
        return;
    };
    if kind.trim().is_empty() {
        return;
    }
    let api_key = h.get("api_key").and_then(|k| k.as_str()).unwrap_or("").to_string();
    let expiration = h.get("expiration").and_then(|e| e.as_u64()).unwrap_or(0) as u32;
    let mut host = ImageHostConfig {
        id: format!(
            "host-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ),
        name: "图床".to_string(),
        endpoint: String::new(),
        api_key,
        file_field: String::new(),
        url_path: String::new(),
        auth_header: String::new(),
        expiration,
    };
    if kind == "imgbb" {
        // 旧 imgbb：展开为通用上传配置
        host.endpoint = "https://api.imgbb.com/1/upload".to_string();
        host.file_field = "image".to_string();
        host.url_path = "data.url".to_string();
        host.auth_header = "query:key".to_string();
    } else if kind == "custom" {
        // 旧 custom：endpoint 原样保留（其它字段用户此前已填）
        host.endpoint = h.get("endpoint").and_then(|e| e.as_str()).unwrap_or("").to_string();
        host.file_field = h.get("file_field").and_then(|e| e.as_str()).unwrap_or("").to_string();
        host.url_path = h.get("url_path").and_then(|e| e.as_str()).unwrap_or("").to_string();
        host.auth_header = h.get("auth_header").and_then(|e| e.as_str()).unwrap_or("").to_string();
    } else {
        return;
    }
    if host.name.trim().is_empty() {
        host.name = if kind == "imgbb" { "ImgBB".to_string() } else { "图床".to_string() };
    }
    cfg.image_hosts.push(host);
    // 不再设置全局 active_image_host：用哪个图床由各模式参数决定，
    // 未设置时各模式走自己的默认策略（视频模式会自动取首个可用图床）。
}

// （原 migrate_workspace_dir 已删除）：工作空间改用独立文件 workspaces.json 后，
// 不再从 config.json 的旧 `workspace_dir` 字段合成一条并自动激活——
// 那条凭空冒出来的「默认空间」就是它产生的。现在没有工作空间就显示为空，由用户在 Tab 新建。

pub fn load(app: &AppHandle) -> AppConfig {
    let path = match config_path(app) {
        Ok(p) => p,
        Err(e) => {
            // 拿不到路径就没法读写配置：记下来并回退默认，绝不猜一个目录。
            log_line(app, &format!("load: 致命 —— {}", e));
            eprintln!("[quickai] {}", e);
            return AppConfig::default();
        }
    };
    // 与 conversations.json 共用同一套读取保护（剥 BOM / 坏档另存 .corrupt），见 persist 模块
    let loaded = persist::load_json::<AppConfig>(app, &path, "config");
    let mut cfg = loaded.value;
    log_line(
        app,
        &format!(
            "load: providers={} chat={} vision={} image={} video={} win={:?}x{:?} pos=({:?},{:?})",
            cfg.providers.len(),
            cfg.chat.slots.len(),
            cfg.vision.slots.len(),
            cfg.image.slots.len(),
            cfg.video.slots.len(),
            cfg.win_w,
            cfg.win_h,
            cfg.win_x,
            cfg.win_y
        ),
    );
    // 只有解析成功才做迁移：损坏回退出来的默认配置没有旧字段可迁
    if loaded.ok {
        migrate_legacy_image_host(&mut cfg, &loaded.raw);
    }
    // 工作空间只存在独立文件 workspaces.json 里（由 Tab 独占读写）。
    // 刻意**不做**自动迁移：文件不存在就是「还没有工作空间」，
    // 等用户在 Tab 里新建时才产生，不凭空多出文件、也不从 config.json 里搬。
    let (ws, active) = load_workspaces(app);
    cfg.workspaces = ws;
    cfg.active_workspace = active;
    cfg
}

pub fn save(app: &AppHandle, cfg: &AppConfig, who: &str) -> std::io::Result<()> {
    // 工作空间归 Tab、只存在独立文件 workspaces.json，**永远不落进 config.json**。
    //
    // 剥离必须放在这一层，而不是各个调用方里：除了 save_config，还有
    // persist_geom（窗口几何）/ set_data_dir / set_tool_config 等路径会直接写这个文件，
    // 它们拿的 state.config 里带着工作空间数据 —— 只在上层剥会漏掉这些，
    // 那正是 config.json 里冒出 workspaces 字段的原因。
    let mut cfg = cfg.clone();
    cfg.workspaces = Vec::new();
    cfg.active_workspace = None;
    // 插件配置剥离（§19.3）：存储真源是各插件目录的 config.json，
    // 主配置不再含任何插件内容（镜像只在内存）。启动时的迁移一次性
    // 把遗留值搬走，这里保证之后的保存不会再写回来。
    cfg.plugin_cfg = std::collections::HashMap::new();
    // 记录每次写盘的调用方与关键内容：providers 数量突然变 0 就能立刻追溯到是谁写的
    log_line(
        app,
        &format!(
            "save[{}]: providers={} chat={} vision={} image={} video={} win={:?}x{:?} pos=({:?},{:?})",
            who,
            cfg.providers.len(),
            cfg.chat.slots.len(),
            cfg.vision.slots.len(),
            cfg.image.slots.len(),
            cfg.video.slots.len(),
            cfg.win_w,
            cfg.win_h,
            cfg.win_x,
            cfg.win_y
        ),
    );
    let path = match config_path(app) {
        Ok(p) => p,
        Err(e) => {
            log_line(app, &format!("save[{}]: 致命 —— {} 本次未写盘", who, e));
            return Err(std::io::Error::new(std::io::ErrorKind::Other, e));
        }
    };

    // 写盘前兜一道：本次内容会把 providers 清空、而磁盘上现有的非空。
    //
    // 为什么不直接拒绝：用户可能就是主动把服务全删了，拒绝会变成误伤。
    // 所以改为**先留一份可回滚的副本 + 显式告警** ——
    // 真出问题时能立刻还原，日志里也能一眼看到是谁、在哪一次把服务清空的。
    if cfg.providers.is_empty() {
        if let Ok(old_raw) = fs::read_to_string(&path) {
            if let Ok(old) = serde_json::from_str::<AppConfig>(&old_raw) {
                if !old.providers.is_empty() {
                    let bak = path.with_file_name(format!(
                        "config.json.pre-empty-{}",
                        now_secs()
                    ));
                    if fs::copy(&path, &bak).is_ok() {
                        log_line(
                            app,
                            &format!(
                                "warn: 本次保存会清空 providers（磁盘上原有 {} 条），已先备份到 {}",
                                old.providers.len(),
                                bak.display()
                            ),
                        );
                    }
                }
            }
        }
    }

    // 与 conversations.json 共用同一套写入保护（未变不写 + 原子替换），见 persist 模块
    persist::save_json(app, &path, &cfg, &format!("config:{}", who), true)
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 未配置任何参数时：保持既有行为（超时不限、连接 10s、不重试）。
    #[test]
    fn defaults_keep_current_behaviour() {
        let cfg = AppConfig::default();
        let l = cfg.tool_limits("builtin/generate_video");
        assert!(l.timeout.is_none());
        assert_eq!(l.connect, 10);
        assert_eq!(l.retries, 0);
    }

    /// `timeout_secs = 0` 与"留空"同义：都是不限。
    /// 这是用户显式表达"不要超时"的唯一方式（输入框里 0 比空白好填）。
    #[test]
    fn zero_timeout_means_unlimited() {
        let mut cfg = AppConfig::default();
        cfg.tool_cfg.insert(
            "builtin/generate_video".to_string(),
            HashMap::from([("timeout_secs".to_string(), json!(0))]),
        );
        assert!(cfg.tool_limits("builtin/generate_video").timeout.is_none());
    }

    /// 填了具体值就生效；retries 封顶 10，防止用户填个 999 把失败请求放大。
    #[test]
    fn explicit_values_and_retries_cap() {
        let mut cfg = AppConfig::default();
        cfg.tool_cfg.insert(
            "builtin/web_fetch".to_string(),
            HashMap::from([
                ("timeout_secs".to_string(), json!(15)),
                ("connect_timeout_secs".to_string(), json!(3)),
                ("retries".to_string(), json!(99)),
            ]),
        );
        let l = cfg.tool_limits("builtin/web_fetch");
        assert_eq!(l.timeout, Some(15));
        assert_eq!(l.connect, 3);
        assert_eq!(l.retries, 10);
    }
}

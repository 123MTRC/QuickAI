import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'

export interface ProviderConfig {
  id: string
  name: string
  base_url: string
  api_key: string
  capabilities: string[]
}

export interface SlotRef {
  provider_id: string
  model: string
  /** 可选：自定义接口路径，视频服务用得上，如 `/videos` */
  endpoint?: string
  /** 可选：附加请求参数（JSON 字符串），会合并进请求体 */
  params?: string
}

/** 一个能力：可配置多个模型候选，active 指向当前生效的那个 */
export interface Capability {
  slots: SlotRef[]
  active: number
}

export type CapKind = 'chat' | 'vision' | 'image' | 'video' | 'embedding' | 'other'

/** 能力槽的 key */
export type CapKey = 'chat' | 'vision' | 'image' | 'video' | 'embedding'

/** 对话 / 绘图 / 视频 三种模式 —— 全项目唯一定义，别处不要再各写一份 */
export type CmdMode = 'chat' | 'image' | 'video'

/** 各模式各自持有的媒体参数字段名 */
export type ModeParamsKey = 'params_chat' | 'params_image' | 'params_video'

/**
 * 「模式 → 能力槽 / 媒体参数字段」的唯一映射表。
 * 以前这个映射靠三元式手写（同一文件里还重复两遍），模式与能力另有四份各写各的类型定义；
 * 现在全部从这张表派生，加一种模式只改这里。
 */
export interface ModeMeta {
  mode: CmdMode
  capKey: CapKey
  paramsKey: ModeParamsKey
  label: string
}

export const MODE_META: ModeMeta[] = [
  { mode: 'chat', capKey: 'chat', paramsKey: 'params_chat', label: '对话' },
  { mode: 'image', capKey: 'image', paramsKey: 'params_image', label: '绘图' },
  { mode: 'video', capKey: 'video', paramsKey: 'params_video', label: '视频' },
]

const MODE_INDEX = new Map(MODE_META.map((m) => [m.mode, m]))

/** 模式 → 对应能力槽 key */
export const capKeyForMode = (mode: CmdMode): CapKey => MODE_INDEX.get(mode)?.capKey ?? 'chat'
/** 模式 → 对应媒体参数字段 key */
export const paramsKeyForMode = (mode: CmdMode): ModeParamsKey =>
  MODE_INDEX.get(mode)?.paramsKey ?? 'params_chat'

/** 公网图床配置：参考图生视频/生图时把本地图上传成公网 URL（全自定义上传） */
export interface ImageHostConfig {
  /** 唯一 ID（列表管理） */
  id: string
  /** 展示名 */
  name: string
  /** 上传接口地址（完整 URL，必填） */
  endpoint: string
  /** API Key / Token（imgbb 必填；custom 可选） */
  api_key: string
  /** 自定义图床：multipart 文件字段名（默认 image） */
  file_field: string
  /** 自定义图床：响应 JSON 取 URL 的点分隔路径（默认 data.url） */
  url_path: string
  /** 自定义图床：鉴权方式（空=Bearer；header:NAME / query:NAME） */
  auth_header: string
  /** ImgBB 自动删除秒数（0=不启用；3600=1 小时；范围 60-15552000） */
  expiration: number
}

/**
 * 图床预设：独立 JSON 配置文件里的一条，用于「新增图床」时自动填好通用字段。
 * 只是"填表辅助"——选定后生成的仍是普通的 ImageHostConfig，存储结构不变。
 */
export interface ImageHostPreset {
  /** 唯一 id；外置清单与内置同名时覆盖内置 */
  id: string
  name: string
  endpoint: string
  file_field: string
  url_path: string
  auth_header: string
  expiration_default: number
  /** true = 接口地址得用户自己填（自建图床，域名人人不同） */
  endpoint_user_input: boolean
  /** 接口地址输入框的提示 */
  endpoint_hint: string
  /** API Key 输入框的提示（去哪弄 key） */
  key_hint: string
}

/** 图床预设清单 + 外置文件路径（文件可以不存在，供界面提示） */
export interface ImageHostPresetsResult {
  presets: ImageHostPreset[]
  external_path: string
}

/**
 * 各模式各自持有的一份媒体参数（目前只有图床）。
 * 图床与其它参数（分辨率/比例/时长）同类，是**可配置项**而非模式固有属性：
 * - null   = 未设置，走该模式默认（对话/绘图=不使用，视频=使用首个可用图床）
 * - ''     = 用户显式设为"不使用"
 * - 'id'   = 用户指定用某个图床
 */
export interface ModeMediaParams {
  image_host: string | null
}

/** Agent（工具调用）设置：控制要不要向模型声明工具、以及怎么声明 */
export interface AgentConfig {
  /** 总开关：false 时完全不声明任何工具（等价纯对话） */
  enabled: boolean
  /** tool_choice：auto（模型自决）/ required（强制先调工具）/ none（不给工具） */
  tool_choice: string
  /** 单次对话最多几轮工具循环（防死循环） */
  max_rounds: number
  /** 请求模型返回思考过程（GLM 系服务需显式 thinking 参数；不支持的服务可能 400） */
  request_thinking: boolean
  /** 单次请求输出 token 上限：0 = 不传（服务默认）。大参数写入防截断（§13.13） */
  max_output_tokens: number
  /** 同时在跑的 LLM 请求上限（1=串行；免费 API 建议 1）。改动后重启生效 */
  max_concurrent_llm: number
  /** 轮内服务错误（429/5xx/超时）自动续接次数，0 = 关闭。参数/鉴权错误不重试 */
  max_error_retries: number
  /** 是否允许 Agent 检索历史对话（跨会话读取属隐私敏感能力，默认关闭；一期只给读，不给写） */
  memory: boolean
}

/** 插件在设置面板里的配置值（APP 的用户配置：存 config.json，与 API 服务同级） */
export interface PluginCfg {
  command?: string | null
  port?: number | null
  args?: string[] | null
  config?: Record<string, string>
  autostart?: boolean | null
  enabled?: boolean | null
}

/** 悬浮侧边栏开关的吸附位置，与 Rust `AppConfig.sidebar_float` 一一对应。
 *
 * 以前这个类型**从未定义**，App.tsx 与 FloatSidebarToggle.tsx 却一直在 import，
 * vite build 不做类型检查所以从没报错 —— 直到跑 `tsc --noEmit` 才暴露。
 * `side` 收窄成 'left' | 'right' 是有意的：Rust 侧只会发这两个值，
 * 收窄后拼错字符串在编译期就能发现。 */
export interface SidebarFloat {
  side: 'left' | 'right'
  /** vy = 垂直位置在「安全区」内的比例 [0,1]，随窗口缩放自适应，不存像素 */
  vy: number
}

export interface AppConfig {
  /** 插件的配置值（设置面板内容），key = 插件 id；与 API 服务同级，同存 config.json */
  plugin_cfg?: Record<string, PluginCfg>
  providers: ProviderConfig[]
  chat: Capability
  vision: Capability
  image: Capability
  video: Capability
  embedding: Capability
  /** 公网图床列表：参考图生视频/生图时把本地图上传成公网 URL（可配多个、编辑删除） */
  image_hosts: ImageHostConfig[]
  /** 各模式各自持有的媒体参数（图床等）。图床不是模式固有属性，而是可配参数 */
  params_chat: ModeMediaParams
  params_image: ModeMediaParams
  params_video: ModeMediaParams
  /** Agent（工具调用）设置：总开关 / tool_choice / 最大轮数 */
  agent: AgentConfig
  /** 被单独停用的工具名（内置与插件通用）；未列出的默认启用 */
  disabled_tools: string[]
  // 注意：技能库（skills）与系统提示词模板库（system_prompts）**不在 AppConfig 里**。
  // 它们是用户内容而非设置，按条目存成独立文件，由 listSkills / saveSkills / listPrompts / savePrompts 读写。
  /** 语音（TTS）设置：自动朗读回复开关（默认关 = 手动） */
  voice?: VoiceConfig
  hotkey: string
  /** 应用内快捷键：action id → 组合键（"Alt+KeyQ" 格式）；缺省项用 SHORTCUT_DEFAULTS */
  shortcuts?: Record<string, string>
  /** 失焦自动隐藏：窗口失去焦点时自动收起，按快捷键再次唤出 */
  auto_hide_on_blur: boolean
  /** 窗口置顶：始终在最前，失焦也不隐藏 */
  always_on_top: boolean
  /** 对话列表是否常驻（侧边栏与聊天区并排、主窗口外扩 300） */
  pinned: boolean
  /** 记住的窗口位置/尺寸（基础宽度，不含常驻外扩的 300） */
  win_x: number | null
  win_y: number | null
  win_w: number | null
  win_h: number | null
  /** 常驻时侧边栏宽度（像素），拖动调宽后记住；null 用默认 300 */
  sidebar_w: number | null
  /** 右侧面板（设置）是否常驻；与 pinned 同一套语义，只是往右外扩 */
  right_pinned?: boolean
  /** 右侧面板宽度（像素）；null 用默认 360 */
  right_w?: number | null
  /** 悬浮侧边栏开关的吸附位置（非常驻模式下的临时弹出开关；可拖动换边）。
   *  vy = 垂直位置在「安全区」内的比例 [0,1]，随窗口缩放自适应，不存像素 */
  sidebar_float?: SidebarFloat
  /** 窗口是否折叠为极简状态（仅输入/输出各一行） */
  collapsed: boolean
  /** 折叠态记住的窗口尺寸（物理像素）；用户自由缩放后下次折叠沿用；null 用默认 460×96 */
  mini_w: number | null
  mini_h: number | null
  /** 内容库（conversations.db + skills/ + prompts/）的存放目录；null = 用默认的应用数据目录 */
  data_dir: string | null
  /** 工作空间列表：用户在「工作空间」Tab 创建 / 管理；单激活，按 active_workspace 取当前 */
  workspaces?: { id: string; name: string; path: string; created_at?: string | null }[]
  /** 当前激活的工作空间 id；null = 未激活任何工作空间 */
  active_workspace?: string | null
  /** 主动索引注入：把当前工作空间的有界文件树快照注入系统提示的开关与上限 */
  workspace_index?: { enabled: boolean; max_entries: number; max_depth: number }
  /** 工具的运行参数（超时 / 重试），key = `"<source>/<name>"`，与 ToolInfo.key 一致 */
  tool_cfg: Record<string, Record<string, unknown>>
  // 插件的设置面板配置值在 plugin_cfg（config.json）里，与 API 服务同级；
  // plugin.json 只保留插件自带的声明与默认值（插件依旧可拆换）
}

/** 保存插件配置时传的键值对；主程序不认识具体字段，只透传给插件。 */
export type PluginConfigPatch = Record<string, unknown>

/** 插件自描述的设置面板字段；主程序据此通用渲染，完全不认识具体插件。 */
export interface UiField {
  /** 下拉选项（type = "select" 时使用；值即显示文本） */
  options?: string[]
  /** 配置键（对应插件 runtime 里的字段，如 command / port / searxng / model） */
  key: string
  label: string
  /** 控件类型：text / number / bool / file / lines */
  type: 'text' | 'number' | 'bool' | 'file' | 'lines' | 'select'
  placeholder?: string
  hint?: string
  /** 若设置，保存时会把该字段值联动写入对应能力槽（如 "chat" / "vision"） */
  capability?: string
  /** 联动写入能力槽时，取哪个字段的值（默认取本字段）。例如 mmproj 字段触发，但写入 model 的值 */
  value_from?: string
}

/** 一个可用工具（内置或插件），设置页「工具」模块据此展示与单独开关 */
export interface ToolInfo {
  /** 工具名（模型在 tool_calls 里返回的 function.name） */
  name: string
  /** 给模型看的说明 */
  description: string
  /** 参数 JSON Schema */
  parameters: Record<string, unknown>
  /** 来源标识：`builtin` 或 `plugin:<id>` */
  source: string
  /** 来源展示名（"内置" 或插件名） */
  source_name: string
  /** 来源插件是否已启用（内置恒为 true） */
  plugin_enabled: boolean
  /** 是否被用户单独停用 */
  disabled: boolean
  /** 实际是否生效：Agent 总开关 && 插件启用 && 未单独停用 */
  active: boolean
  /** 唯一键 `<source>/<name>`：运行参数按它存取，避免与同名内置工具相撞 */
  key: string
  /** 运行参数声明：核心兜底字段（超时等）+ 插件自己声明的字段 */
  config_ui: UiField[]
  /** 运行参数当前值；没设置过的字段不出现（留空即沿用内置默认） */
  config: Record<string, unknown>
}

/** 插件运行态 */
export interface PluginStatus {
  id: string
  name: string
  provider_id: string
  /** 进程已拉起 */
  running: boolean
  /** 端口已能连上＝可以服务了 */
  ready: boolean
  port: number
  models: string[]
  /** 实际会启动的 exe 路径 */
  command: string
  /** 插件自描述的设置面板 schema，主程序按此通用渲染 */
  config_ui: UiField[]
  /** 各配置项当前值（key → value），供编辑面板回显；主程序不关心具体键含义 */
  config: Record<string, unknown>
}

/** 取能力当前生效的模型（下标越界时退回第一个） */
export const currentSlot = (cap: Capability | undefined): SlotRef | undefined => {
  if (!cap || !cap.slots.length) return undefined
  return cap.slots[cap.active] ?? cap.slots[0]
}

export interface MediaResult {
  kind: 'url' | 'b64' | 'task' | 'raw'
  value: string
}

/** 统一媒体产出事件（media://result）：在 MediaResult 之外带上"是图片还是视频"。
 *  以前生图走 chat://media、生视频走 video://result，前端要订阅两个且无从分辨。 */
export interface MediaEvent extends MediaResult {
  media_type: 'image' | 'video'
}

/** 过程步骤：Agent 工具调用与手动生成链路统一为同一结构，用 source 区分来源 */
export interface Step {
  id: string
  name: string
  /** agent（模型自主调工具）| manual（手动生图/生视频） */
  source: string
  /** start | uploaded | done | error */
  phase: string
  ms?: number | null
  /** 入参（图片已脱敏为摘要）：prompt / size / params / images / 图床 host 等 */
  args?: Record<string, unknown> | null
  result?: string | null
  error?: string | null
  /** 分轮归属（§13.2）：属于第几轮，渲染时内联到对应叙述气泡后；null = 旧数据/手动链路 */
  round?: number | null
}

/** 第 3 层的一项产出：text（正文）/ image / video（媒体）/ error */
export interface Out {
  kind: string
  text?: string | null
  media?: MediaResult | null
  usage?: UsageOut | null
  error?: string | null
  /** 分轮消息流（§13.2）：属于 agent 循环第几轮（1 起）；null = 旧数据/非分轮产出 */
  round?: number | null
  /** 该轮思考内容（reasoning_content），默认折叠显示 */
  thinking?: string | null
}

/** 产出统计：用时 + token，显示在正文底部 */
export interface UsageOut {
  elapsedMs?: number
  promptTokens?: number
  completionTokens?: number
  totalTokens?: number
}

/** 第 2 层：过程。恒存在；无工具调用时 steps 为空数组（不渲染，但记录保留） */
export interface Process {
  steps: Step[]
  total_ms: number
}

/** 第 1 层：用户输入 */
/** 非图片附件的元信息（随轮次落库，对话流里显示用；内容不存——已注入提示词或已落盘） */
export interface TurnAttachment {
  kind: 'text' | 'file'
  name: string
  size?: number | null
  /** file 类：落盘绝对路径（回看时可直接打开） */
  path?: string | null
  path_rel?: string | null
  /** 视频抽帧缩略图 dataURL */
  thumb?: string | null
  truncated?: boolean
}

export interface TurnUser {
  text: string
  images?: string[] | null
  mode: string
  params?: Record<string, unknown> | null
  attachments?: TurnAttachment[] | null
  /** chat 模式实际发给模型的文本（技能展开/引用注入后）；重新生成用它重放 */
  sent_text?: string | null
}

/**
 * 一轮对话 = 一个「体块」，固定三层：
 *   第 1 层 user    —— 用户输入
 *   第 2 层 process —— 过程（空则不渲染）
 *   第 3 层 outs    —— 输出结果数组，整体必然排在 process 之后
 * 顺序由结构保证，不依赖写入时机。
 */
export interface Turn {
  id: string
  created_at: number
  mode: string
  user: TurnUser
  process: Process
  outs: Out[]
}

export interface Conversation {
  id: string
  title: string
  system_prompt: string
  turns: Turn[]
  /** 上下文切断时间点：早于它的轮次不参与模型上下文（取代旧的 divider 消息） */
  context_cleared_at?: number | null
  /** 会话级执行计划（P1 计划工具组）：跨轮次存活，由 create_plan / update_todo 维护 */
  plan?: Plan | null
  /** 谱系（P2 子会话委派）：父会话 id；null/缺省 = 顶层会话。子会话不进侧边栏主列表 */
  parent_id?: string | null
  /** 谱系深度：顶层 0。用于识别子会话（>0 即子会话） */
  depth?: number
  created_at: number
  updated_at: number
}

/** 一条计划待办。status: pending | in_progress | done | cancelled（字符串口径与 Out.kind 一致） */
export interface PlanTodo {
  id: number
  text: string
  status: string
}

/** 会话级执行计划：挂在会话上（与 summary 同级、同生命周期），每轮注入 system 供模型记忆 */
export interface Plan {
  goal: string
  created_at: number
  updated_at: number
  todos: PlanTodo[]
}

/** 系统提示词模板（可复用库）。与对话解耦：加载某条时把 content 复制进会话快照。 */
export interface PromptTemplate {
  /** 稳定 ID */
  id: string
  /** 展示名 */
  name: string
  /** 提示词正文 */
  content: string
  /** 创建时间（UNIX 毫秒） */
  created_at?: number
  /** 更新时间（UNIX 毫秒） */
  updated_at?: number
}

/** 生成一条空白提示词模板（id 用时间戳，避免与已有冲突）。侧边栏「＋」与悬浮钮右键菜单共用 */
export function newPromptTemplate(): PromptTemplate {
  const now = Date.now()
  return { id: `prompt-${now}`, name: '新提示词', content: '', created_at: now, updated_at: now }
}

/**
 * 技能：用户用 `/trigger` 或侧边栏点击触发的**一次性提示词指令**。
 *
 * 与系统提示词（PromptTemplate）的区别：
 * - 提示词是「人设」，作用于**整个对话**；
 * - 技能是「咒语」，只作用于**这一次输入**。
 * 因此数据上分开存，UI 上并列在侧边栏。
 */
export interface Skill {
  /** 稳定 ID */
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
  /**
   * 参考文件（导入技能包时带进来的 `references/` 等内容）。
   * 主流技能包的正文常要求"去读某个参考文件"，没有它们技能跑不出结果。
   */
  refs?: SkillRef[]
  /** 创建时间（UNIX 毫秒） */
  created_at?: number
  /** 更新时间（UNIX 毫秒） */
  updated_at?: number
}

/** 技能附带的参考文件（保持包内相对路径，便于正文里"读 xxx"的指示仍对得上） */
export interface SkillRef {
  path: string
  content: string
}

/**
 * 从文件 / 文件夹 / zip 导入技能，由后端解析（前端没有 fs 权限读不到内容）。
 *
 * 支持市面主流格式：
 * - **zip 技能包**（最常见：GitHub 下载的技能仓库，自动定位含 SKILL.md 的根目录）
 * - 已解压的**文件夹**（含 SKILL.md）
 * - Claude Agent Skills 的 `SKILL.md`、Cursor Rules 的 `.mdc`、纯文本 `.md` / `.txt`
 * - 本应用技能包 `.json`（单条或数组）
 *
 * 参考文件（`references/` 等）会一并带进 `Skill.refs`——正文常要求去读它们。
 *
 * 只做解析，不合并——重名冲突由前端按现有技能处理。
 */
export const importSkillFiles = (paths: string[]) =>
  invoke<Skill[]>('import_skill_files', { paths })

/** 生成一条空白技能（id 用时间戳，避免与已有冲突） */
export function newSkill(): Skill {
  const now = Date.now()
  return {
    id: `skill-${now}`,
    trigger: '',
    name: '新技能',
    desc: '',
    content: '',
    created_at: now,
    updated_at: now,
  }
}

/** 可填入的能力槽（不含 other，列表不做能力猜测）。
 *  SlotTarget 与 CapKey 本是同一个东西，这里统一由 CAP_KEYS 派生，不再各定义一份。 */
export const CAP_KEYS: CapKey[] = ['chat', 'vision', 'image', 'video', 'embedding']
export const SLOT_TARGETS = CAP_KEYS
export type SlotTarget = CapKey

export const CAP_LABEL: Record<CapKind, string> = {
  chat: '对话',
  vision: '视觉',
  image: '绘画',
  video: '视频',
  embedding: '向量',
  other: '其他',
}

// ---- 配置 ----
export const getConfig = () => invoke<AppConfig>('get_config')
export const saveConfig = (cfg: AppConfig) => invoke('save_config', { cfg })

/** 工作空间 Tab 独占：只写独立的 workspaces.json，完全不经设置保存通道 */
export const saveWorkspaces = (
  workspaces: NonNullable<AppConfig['workspaces']>,
  activeWorkspace: string | null,
) =>
  // Tauri 约定：JS 端传 camelCase，由它转换成 Rust 的 snake_case 参数。
  // 这里曾写成 snake_case 的 active_workspace，导致参数匹配不上、
  // 后端始终收到 None —— 表现为「设为当前」点了没用、激活态永远落不进文件。
  invoke('save_workspaces', { workspaces, activeWorkspace })

// ---- 内容库：对话在 conversations.db，技能/提示词是独立文件（都不在 config.json），目录可配置 ----
export const listSkills = () => invoke<Skill[]>('list_skills')
export const saveSkills = (list: Skill[]) => invoke('save_skills', { list })
export const listPrompts = () => invoke<PromptTemplate[]>('list_prompts')
export const savePrompts = (list: PromptTemplate[]) => invoke('save_prompts', { list })
/** 图床预设清单（内置 + 外置合并）。为空则前端走手填路径 */
export const listImageHostPresets = () =>
  invoke<ImageHostPresetsResult>('list_image_host_presets')
/** 设置内容库目录；null = 恢复默认。返回迁移后的对话库文件路径 */
export const setDataDir = (dir: string | null) => invoke<string>('set_data_dir', { dir })
/** 是否处于便携模式（数据目录由启动脚本的环境变量 QUICKAI_HOME 指定，设置页不可改） */
export const portableMode = () => invoke<boolean>('portable_mode')
/** 导出全部对话为 Markdown 到指定目录；返回导出的条数 */
export const exportConversations = (dir: string) =>
  invoke<number>('export_conversations', { dir })
/** 一键备份：把 conversations.db + config.json + skills/ + prompts/ 原样拷到指定目录；
 *  返回实际创建的备份目录路径。与「导出 Markdown」不同，备份可原样放回、应用照常读写。 */
export const createBackup = (dir: string) => invoke<string>('create_backup', { dir })
export const setHotkey = (hotkey: string) => invoke<string>('set_hotkey', { hotkey })
/** 通知后端原生对话框（文件选择等）已打开/关闭：打开期间窗口失焦不触发自动隐藏 */
export const setDialogOpen = (open: boolean) => invoke('set_dialog_open', { open })
/** 列出插件目录里可用的模型（plugins/<id>/models/ 下的文件名） */
export const listPluginModels = (providerId: string) =>
  invoke<string[]>('list_plugin_models', { providerId })
/** 插件 provider 的 id 前缀；这类 provider 由插件目录决定，不写进配置 */
export const isPluginProvider = (id: string) => id.startsWith('plugin:')
/** 查询所有插件的运行/就绪状态 */
export const getPluginStatus = () => invoke<PluginStatus[]>('plugin_status')
/** 手动启动插件（会等到就绪或超时） */
export const startPlugin = (providerId: string, model?: string) =>
  invoke<void>('start_plugin', { providerId, model })
/** 停止插件进程 */
export const stopPlugin = (providerId: string) => invoke<void>('stop_plugin', { providerId })
/** 重启插件（改了参数/端口后用） */
export const restartPlugin = (providerId: string) =>
  invoke<void>('restart_plugin', { providerId })
/** 重新扫描插件目录，返回最新状态 */
export const rescanPlugins = () => invoke<PluginStatus[]>('rescan_plugins')
/** 列出全部可用工具（内置 + 插件声明的），给设置页「工具」模块用 */
export const listTools = () => invoke<ToolInfo[]>('list_tools')
/** 保存某个工具的运行参数（超时 / 重试）；整体覆盖该工具原来的配置 */
export const setToolConfig = (key: string, values: Record<string, unknown>) =>
  invoke<void>('set_tool_config', { key, values })
/** 保存插件配置的返回：最新状态 + 整理好的面板值（供前端提交进 draft 统一落盘） */
export interface SavePluginResult {
  status: PluginStatus[]
  cfg: PluginCfg
}

/** 保存插件配置：把新值应用到插件运行态（必要时重启）；落盘由前端提交 draft 后统一进行 */
export const savePluginConfig = (providerId: string, patch: PluginConfigPatch) =>
  invoke<SavePluginResult>('save_plugin_config', { providerId, patch })
/** 用系统默认程序打开日志（独立窗口，可与主窗口并排） */
export const openLogWindow = (providerId?: string) =>
  invoke<void>('open_log_window', { providerId })
/** 用系统默认程序打开日志文件 */
export const openLogExternally = (providerId: string) =>
  invoke<void>('open_log_externally', { providerId })

// ---- 会话 ----
export const listConversations = () => invoke<Conversation[]>('list_conversations')
export const createConversation = (title?: string, systemPrompt?: string) =>
  invoke<Conversation>('create_conversation', { title, systemPrompt })
export const updateConversation = (id: string, title?: string, systemPrompt?: string) =>
  invoke('update_conversation', { id, title, systemPrompt })
export const deleteConversation = (id: string) => invoke('delete_conversation', { id })
export const clearConversation = (id: string) => invoke('clear_conversation', { id })
/** 放弃当前会话的执行计划（整体移除；区别于把待办逐条标 cancelled） */
export const clearPlan = (conversationId: string) =>
  invoke('clear_plan', { conversationId })

/** 一条常驻记忆（记忆方案阶段 3）。设置页审查块与后端 MemoryRow 同构 */
export interface MemoryRow {
  id: number
  fact: string
  source_conv_id: string
  created_at: number
  updated_at: number
  importance: number
}
/** 全部长期记忆（设置页「常驻记忆」块） */
export const listAllMemories = () => invoke<MemoryRow[]>('list_all_memories')
/** 删除一条长期记忆；返回被删内容（null = 没这条） */
export const deleteMemory = (id: number) => invoke<string | null>('delete_memory', { id })
/** 生成一组文本的 embedding（用 embedding 能力槽；知识库/记忆阶段 4 用） */
export const generateEmbedding = (input: string[]) =>
  invoke<number[][]>('generate_embedding', { input })
// ---- 轮次写入：所有模式共用同一条保存流程，一律按 turnId 定点写入对应层 ----
/** 第 1 步：开一轮（写第 1 层用户输入），返回 turnId */
export const createTurn = (
  conversationId: string,
  mode: string,
  text: string,
  images?: string[],
  params?: Record<string, unknown>,
  attachments?: TurnAttachment[],
  sentText?: string,
) =>
  invoke<string>('create_turn', {
    conversationId,
    mode,
    text,
    images,
    params,
    attachments,
    sentText,
  })
/** 第 2 步：写第 2 层过程步骤 */
export const appendStep = (conversationId: string, turnId: string, step: Partial<Step>) =>
  invoke<void>('append_step', { conversationId, turnId, step })
/** 第 3 步：写第 3 层产出（正文 / 图片 / 视频 / 错误） */
export const addOut = (conversationId: string, turnId: string, out: Partial<Out>) =>
  invoke<void>('add_out', { conversationId, turnId, out })
/** 第 4 步：收尾（记录本轮过程总耗时） */
export const finalizeTurn = (conversationId: string, turnId: string, totalMs: number) =>
  invoke<void>('finalize_turn', { conversationId, turnId, totalMs })
/** 重新生成前定点重置：只清这一轮的第 2、3 层，保留第 1 层用户输入 */
export const resetTurn = (conversationId: string, turnId: string) =>
  invoke<void>('reset_turn', { conversationId, turnId })

// ---- 能力 ----
export const sendMessage = (
  conversationId: string,
  turnId: string,
  text: string,
  attachments?: string[],
) => invoke<string>('send_message', { conversationId, turnId, text, attachments })
export const listModels = (baseUrl: string, apiKey: string) =>
  invoke<string[]>('list_models', { baseUrl, apiKey })
export const generateImage = (prompt: string, size?: string, images?: string[]) =>
  invoke<MediaResult>('generate_image', { prompt, size, images })
/**
 * 提交视频任务。
 * - 不传图 → 文生视频（mode=text）
 * - 传 images → 参考图（mode=reference）
 * - 传 firstFrame / lastFrame 任一 → 首尾帧（mode=keyframe，两者至少给一个）
 * 三种模式互斥，后端会按传入内容自动决定 mode。
 */
export const generateVideo = (
  prompt: string,
  params?: string,
  images?: string[],
  firstFrame?: string,
  lastFrame?: string,
) =>
  invoke<void>('generate_video', { prompt, params, images, firstFrame, lastFrame })
/** 重新生成最后一条回复 */
export const regenerateChat = (conversationId: string) =>
  invoke<void>('regenerate_chat', { conversationId })

/**
 * 请求停止当前这一轮生成。
 * 只置一个标志，后端在流式读取 / agent 轮次 / 工具调用的间隙检查；
 * **已生成的内容照常收尾落库**，后续仍会收到 done（前端 busy 随之解除）。
 */
export const cancelTurn = () => invoke<void>('cancel_turn')

// ---------- 交互卡片（工具第二批 present_interactive） ----------

/** present_interactive 卡片回话：answer=null 表示用户取消。一次性——
 *  已答复/已超时/未知 id 会得到「已失效」错误，卡片据此置灰 */
export const resolveInteractive = (presentId: string, answer: string | null) =>
  invoke<void>('resolve_interactive', { presentId, answer })

// ---------- 应用内快捷键 ----------

/** 应用内快捷键默认键位（action id → 组合键，e.code 表示，与全局热键同款格式） */
export const SHORTCUT_DEFAULTS: Record<string, string> = {
  panel_left: 'KeyQ',
  panel_right: 'KeyE',
  pin_left: 'Alt+KeyQ',
  pin_right: 'Alt+KeyE',
  tab_conv: 'Alt+Digit1',
  tab_prompt: 'Alt+Digit2',
  tab_skill: 'Alt+Digit3',
  tab_ws: 'Alt+Digit4',
  tab_service: 'Alt+Digit5',
  tab_tools: 'Alt+Digit6',
  tab_general: 'Alt+Digit7',
}

/** 各快捷键动作的展示名（设置页清单用） */
export const SHORTCUT_LABELS: Record<string, string> = {
  panel_left: '开 / 收 左侧栏',
  panel_right: '开 / 收 右侧栏',
  pin_left: '左侧栏 常驻 / 浮层',
  pin_right: '右侧栏 常驻 / 浮层',
  tab_conv: '会话',
  tab_prompt: '提示词',
  tab_skill: '技能',
  tab_ws: '工作空间',
  tab_service: '服务',
  tab_tools: '工具',
  tab_general: '常规',
}

// ---------- 工作空间文件管理器（只读 v1） ----------

export interface WsDirEntry {
  name: string
  is_dir: boolean
  size: number
  /** 修改时间（Unix 毫秒；取不到为 0） */
  modified_ms: number
}

export interface WsDirList {
  entries: WsDirEntry[]
  /** 超出后端单目录上限被隐藏的条目数（0 = 全量） */
  hidden: number
}

export interface WsFileContent {
  content: string
  size: number
  truncated: boolean
  is_text: boolean
}

/** 列工作空间内某目录（rel 相对工作空间根，'' = 根） */
export const listWorkspaceDir = (rel: string) =>
  invoke<WsDirList>('fs_list_workspace_dir', { rel })

/** 读工作空间内某文本文件（rel 同上；二进制 is_text=false，content 为空） */
export const readWorkspaceFile = (rel: string) =>
  invoke<WsFileContent>('fs_read_workspace_file', { rel })

/** 附件落盘结果：abs_path 恒有；rel_path 仅在已激活工作空间时有（files/xxx） */
export interface WsSaved {
  abs_path: string
  rel_path: string | null
}

/** 保存输入框拖入的附件到工作空间 files/（发送时调用，32MB 上限） */
export const saveWorkspaceAttachment = (name: string, dataB64: string) =>
  invoke<WsSaved>('fs_save_attachment', { name, dataB64 })

// ---- 文件管理器右键写操作（增删改；查=fs_list/fs_read） ----

/** 在 rel_dir 下新建文件/文件夹（已存在拒绝，不覆盖） */
export const createWorkspaceEntry = (relDir: string, name: string, isDir: boolean) =>
  invoke<WsSaved>('fs_create_workspace_entry', { relDir, name, isDir })

/** 重命名（只改最后一段名；根目录拒绝） */
export const renameWorkspaceEntry = (rel: string, newName: string) =>
  invoke<WsSaved>('fs_rename_workspace_entry', { rel, newName })

/** 删除（目录必须 recursive=true，前端 confirm 后传；根目录拒绝） */
export const deleteWorkspaceEntry = (rel: string, recursive: boolean) =>
  invoke<void>('fs_delete_workspace_entry', { rel, recursive })

/** 用系统默认程序打开（Rust 侧 opener，错误以字符串返回——必可见） */
export const openPathExternal = (path: string) =>
  invoke<void>('open_path_externally', { path })

// ---------- 生成参数：分辨率（百万像素） × 比例 × 计算方式 → 宽高（图片与视频共用） ----------

/** 1MP 的基准边长：1K = 1024，即 1MP@1:1 = 1024×1024 */
export const MP_BASE_EDGE = 1024

/** 绘图分辨率档位用百万像素：最多到 1MP（0.25/0.5/1MP） */
export const IMAGE_MEGAPIXELS = [
  { id: '0.25mp', label: '0.25MP', mp: 0.25 },
  { id: '0.5mp', label: '0.5MP', mp: 0.5 },
  { id: '1mp', label: '1MP', mp: 1 },
]

/** 视频分辨率档位：以垂直像素(P) 区分 480P / 720P / 1080P */
export const VIDEO_RESOLUTIONS = [
  { id: '480p', label: '480P', height: 480 },
  { id: '720p', label: '720P', height: 720 },
  { id: '1080p', label: '1080P', height: 1080 },
]

/** 比例（图片与视频共用）。auto = 原图比例，仅在有输入图片时可用 */
export const RATIOS = ['1:1', '2:3', '3:2', '3:4', '4:3', '9:16', '16:9', '9:21', '21:9', 'auto']
export const RATIO_LABELS: Record<string, string> = { auto: '原图比例' }
export const ratioLabel = (r: string) => RATIO_LABELS[r] ?? r

/** 三种换算口径都提供，由下拉切换，满足不同平台/工作流的习惯 */
export const CALC_MODES = [
  { id: 'edge', label: '按边长（1MP = 1024 基准边长）' },
  { id: 'area', label: '按面积（总像素恒定）' },
  { id: 'short', label: '按短边（短边 = 1024 × MP）' },
] as const
export type CalcMode = (typeof CALC_MODES)[number]['id']

export function parseRatio(ratio: string): [number, number] {
  if (!ratio || ratio === 'auto') return [1, 1]
  const [a, b] = ratio.split(':').map(Number)
  if (!a || !b || !isFinite(a) || !isFinite(b)) return [1, 1]
  return [a, b]
}

/**
 * 百万像素 + 比例 + 计算方式 → 宽高（对齐到 8 的倍数，便于各类模型/接口接受）。
 * - edge ：基准边长 = 1024×MP 作为长边 → 0.5MP@1:1 = 512×512，1MP@16:9 = 1024×576
 * - area ：总像素恒定 = MP×1024² → 1MP@16:9 ≈ 1368×768（各比例总像素一致）
 * - short：短边 = 1024×MP → 1MP@16:9 ≈ 1824×1024
 */
export function calcSize(mp: number, ratio: string, mode: CalcMode = 'edge'): [number, number] {
  const [rw, rh] = parseRatio(ratio)
  const r = rw / rh
  let w: number
  let h: number
  if (mode === 'area') {
    const total = mp * MP_BASE_EDGE * MP_BASE_EDGE
    w = Math.sqrt(total * r)
    h = Math.sqrt(total / r)
  } else if (mode === 'short') {
    if (rw >= rh) {
      h = MP_BASE_EDGE * mp
      w = h * r
    } else {
      w = MP_BASE_EDGE * mp
      h = w / r
    }
  } else {
    if (rw >= rh) {
      w = MP_BASE_EDGE * mp
      h = w / r
    } else {
      h = MP_BASE_EDGE * mp
      w = h * r
    }
  }
  w = Math.max(8, Math.round(w / 8) * 8)
  h = Math.max(8, Math.round(h / 8) * 8)
  return [w, h]
}

export interface MediaOptions {
  mp?: number
  ratio?: string
  mode?: CalcMode
  seconds?: number
  /** 视频垂直分辨率（480/720/1080）：给定时按「高度 × 比例」算宽高，优先于 mp */
  resolutionP?: number
}

/** 视频：把分辨率 / 比例 / 时长打包成附加参数 JSON，由后端合并进请求体。
 *  字段命名对齐 agnes 视频接口：size("720P")、aspect_ratio、seconds(字符串)。 */
export function buildVideoParams(o: MediaOptions): string {
  const size = o.resolutionP ? `${o.resolutionP}P` : '720P'
  const aspect_ratio = o.ratio ?? '16:9'
  // 不再前端写死 mode：三种模式（text / reference / keyframe）媒体字段互斥，
  // 由后端按"有没有参考图 / 有没有首尾帧"统一判定并设置，避免前后端不一致。
  // 参考图与首尾帧都必须是公网 URL，本地图由图床上传（见「公网图床」设置）。
  const out: Record<string, unknown> = { size, aspect_ratio }
  if (o.seconds) out.seconds = String(o.seconds)
  return JSON.stringify(out)
}

/** 图片：算出 "WxH" 尺寸串，作为 generateImage 的 size 参数 */
export function buildImageSize(o: MediaOptions): string {
  const [w, h] = calcSize(o.mp ?? 1, o.ratio ?? '1:1', o.mode ?? 'edge')
  return `${w}x${h}`
}

// ---- 面板（主窗口扩宽） ----
/**
 * 面板停靠/取消停靠：常驻时把主窗口往**该侧**外扩 `width`（= 面板实际宽度）。
 * 左侧向左生长（左缘动、右缘不动），右侧向右生长（左缘不动），
 * 于是中间的对话区始终不动。
 *
 * @param side   'left' | 'right'
 * @param docked 是否常驻
 * @param width  面板实际宽度
 * @param minWidth **窗口总宽下限**（= 聊天区最小宽度 + 所有常驻面板宽度之和）。
 *                 由前端算好：拖动面板宽度后后端记账会落后一步，只有前端知道两侧真实宽度。
 */
export const setPanelDocked = (
  side: 'left' | 'right',
  docked: boolean,
  width: number,
  minWidth: number,
) => invoke('set_panel_docked', { side, docked, width, minWidth })

/**
 * 右侧面板的分界线（面板内侧 = 它的左缘），与左侧对称。
 *
 * @param minWidth **窗口总宽下限**（含所有常驻面板），不是"聊天区 + 本面板"
 */
export const setWindowRightEdge = (delta: number, minWidth: number) =>
  invoke('set_window_right_edge', { delta, minWidth })

/**
 * 常驻态拖动"侧边栏与聊天区的分界线"：平移主窗口左缘（右缘不动），宽度反向变化。
 * 侧边栏宽度不变、整体跟着移动；被拖的那条边（= 聊天区左边界）完全跟随鼠标。
 *
 * @param minWidth **窗口总宽下限**（= 聊天区最小宽度 + 所有常驻面板宽度之和），
 *                 保证聊天区缩不到没法用 —— 两侧都常驻时必须把**两侧**都算进去
 */
export const setWindowLeftEdge = (delta: number, minWidth: number) =>
  invoke('set_window_left_edge', { delta, minWidth })

/** 设置窗口最小宽度（侧边栏宽度变化后要跟着抬，否则聊天区又能被缩窄） */
export const setWindowMinWidth = (minWidth: number) =>
  invoke('set_window_min_width', { minWidth })

// ---- 窗口置顶 ----
export const setAlwaysOnTop = (on: boolean) =>
  invoke('set_always_on_top', { on })

// ---- 关闭按钮：记几何后隐藏到托盘 ----
export const hideWindow = () => invoke('hide_window')

// ---- 事件 ----
export const onChunk = (cb: (text: string) => void) =>
  listen<string>('chat://chunk', (e) => cb(e.payload))
export const onError = (cb: (text: string) => void) =>
  listen<string>('chat://error', (e) => cb(e.payload))
export const onDone = (cb: () => void) => listen('chat://done', () => cb())

/** 思考增量（chat://think，§13.3）：与正文分通道，前端分别累积、思考默认折叠 */
export const onThink = (cb: (chunk: string) => void) =>
  listen<string>('chat://think', (e) => cb(e.payload))

/** 参数流式信号（chat://toolargs，§13.13）：本轮开始输出工具调用参数。
 *  大写入的参数要流很久，这段「无声期」用它显示「正在组织调用…」（瞬态，不落库）。 */
export const onToolArgs = (cb: () => void) =>
  listen('chat://toolargs', () => cb())

/** 轮次封口信号（chat://round，§13.3）：一轮流式结束且模型发起了工具调用。
 *  前端把累积的思考+正文封成本地 Out 并清空两条流，开始下一轮。 */
export interface RoundEvent {
  round: number
}
export const onRound = (cb: (e: RoundEvent) => void) =>
  listen<RoundEvent>('chat://round', (e) => cb(e.payload))

/** 一次工具调用的进度；后端在工具开始/结束时各推一条 */
/** 统一过程步骤事件（step://event）。
 *
 * 以前 Agent 工具调用走 chat://tool、手动生图/生视频走 gen://step，前端要订阅两个事件、
 * 各自转换一次。现在后端只发这一条，用 `source` 区分来源（与存档 Step.source 同义）。 */
export interface StepEvent {
  /** start | done | error */
  phase: string
  name: string
  /** agent（模型自主调工具）| manual（手动生图/生视频链路） */
  source: string
  /** 工具入参（Agent 链路，原始字符串） */
  arguments?: string
  result?: string
  error?: string
  ms?: number
  /** true = 模型调用了不存在的工具（幻觉），核心已忽略，并未真正执行 */
  unknown?: boolean
  /** true = 与本次对话中已生成过的图片描述重复，已跳过（避免重复出图） */
  repeat?: boolean
  // ---- 手动链路的入参（图片已脱敏为摘要，不会带完整 2MB base64）----
  prompt?: string
  size?: string | null
  /** 视频模式标签：文生 / 参考生 / 首尾帧 */
  mode?: string | null
  seconds?: string | null
  params?: string | null
  images?: { kind: string; preview: string; len?: number }[]
  first_frame?: { kind: string; preview: string; len?: number } | null
  last_frame?: { kind: string; preview: string; len?: number } | null
  /** 分轮归属（§13.9）：属于 agent 循环第几轮；缺省 = 旧数据/手动链路 */
  round?: number
  /** 所属会话 id（#4 步骤直写）：前端暂不消费，多会话并发的铺路 */
  conversation_id?: string
  /** upload_image 专用：所用图床名 */
  host?: string
  /** upload_image 专用：解析出的公网 URL 摘要 */
  urls?: { kind: string; preview: string; len?: number }[]
}

export const onStep = (cb: (step: StepEvent) => void) =>
  listen<StepEvent>('step://event', (e) => cb(e.payload))

/** 统一媒体产出：生图与生视频都推 media://result，用 media_type 区分；前端展示并落库 */
export const onMediaResult = (cb: (r: MediaEvent) => void) =>
  listen<MediaEvent>('media://result', (e) => cb(e.payload))

/** 一轮对话累计的 token 用量：后端 run_conversation 结束时推 chat://usage，
 *  用于助手消息底部显示「用时 / 输入 / 输出 / 速度」。各字段可能为 0（provider 未回传）。 */
export interface Usage {
  prompt_tokens: number
  completion_tokens: number
  total_tokens: number
  // 本轮（含多轮 agent）总耗时，毫秒
  elapsed_ms: number
}
export const onUsage = (cb: (u: Usage) => void) =>
  listen<Usage>('chat://usage', (e) => cb(e.payload))

// （原 GenStep / onGenStep / onVideoResult 已并入上面的 StepEvent / onStep / onMediaResult：
//  步骤统一走 step://event，媒体产出统一走 media://result。）
export const onVideoProgress = (cb: (text: string) => void) =>
  listen<string>('video://progress', (e) => cb(e.payload))

/** 插件运行状态变化（懒启动 / 手动启停 / 扫描）：后端主动推送，设置页据此实时刷新 */
export const onPluginStatus = (cb: (status: PluginStatus[]) => void) =>
  listen<PluginStatus[]>('plugin://status', (e) => cb(e.payload))

/** 计划更新事件（plan://update，P1 计划工具组）：create_plan / update_todo 改动后推送。
 *  plan 为 null 表示计划被整体放弃（clear_plan），卡片随之消失。
 *  带 conversation_id，防止并开多窗时把别的会话的计划刷进来。 */
export interface PlanEvent {
  conversation_id: string
  plan: Plan | null
}
export const onPlanUpdate = (cb: (e: PlanEvent) => void) =>
  listen<PlanEvent>('plan://update', (e) => cb(e.payload))

/** 危险工具审批请求：后端在「真正执行之前」发出，等前端回话后才继续。
 *  不回话 / 超时（后端 120s）一律按拒绝处理。 */
export interface ApproveRequest {
  id: string
  name: string
  /** 模型给的原始入参（JSON 字符串） */
  arguments: string
}
export const onToolApprove = (cb: (req: ApproveRequest) => void) =>
  listen<ApproveRequest>('tool://approve', (e) => cb(e.payload))

/** 答复某次审批请求：ok=true 允许执行，false 拒绝；
 *  grantSession=true（须配合 ok）= 该工具在本会话树内不再询问（重启失效） */
export const approveTool = (id: string, ok: boolean, grantSession = false) =>
  invoke('approve_tool', { id, ok, grantSession })

/** 撤销某会话（树）的全部工具放行：恢复逐次询问 */
export const revokeToolGrants = (convId: string) =>
  invoke('revoke_tool_grants', { convId })

/** 列出某会话（树）已放行的工具键（"source/name"） */
export const listToolGrants = (convId: string) =>
  invoke<string[]>('list_tool_grants', { convId })

/** 语音（TTS）设置（§17 语音插件） */
export interface VoiceConfig {
  /** 回复完成后自动朗读（默认关 = 手动） */
  auto_read: boolean
}

/** TTS 合成结果：base64 音频 + 元信息（音频已落位数据目录 voice/） */
export interface SpeakResult {
  path: string
  engine: string
  mime: string
  audio_base64: string
}

/** 朗读一段文本（经语音插件 tts_speak 合成，返回 base64 音频） */
export const speak = (text: string, voice?: string, rate?: string) =>
  invoke<SpeakResult>('speak', { text, voice, rate })

/** 取回模型自主朗读（tts_speak 工具）生成的音频（按路径，白名单校验） */
export const voiceAudio = (path: string) =>
  invoke<SpeakResult>('voice_audio', { path })

/** 清空数据目录 voice/ 下的全部音频，返回删除数量 */
export const voiceCleanup = () => invoke<number>('voice_cleanup')

/** 语音转写（STT）：16kHz mono WAV 的 base64 → 文本（faster-whisper 本地转写） */
export const sttTranscribe = (audioBase64: string) =>
  invoke<string>('stt_transcribe', { audioBase64 })

/** 子会话状态变化事件（child://state，P2b §14.4） */
export interface ChildStateEvent {
  conversation_id: string
  state: 'running' | 'done' | 'failed'
}
export const onChildState = (cb: (e: ChildStateEvent) => void) =>
  listen<ChildStateEvent>('child://state', (e) => cb(e.payload))

/** 工作空间内容被改动（write_file/edit_file/生图落盘/附件保存）——文件管理器自动刷新 */
export const onWsMutated = (cb: () => void) => listen('ws://mutated', () => cb())

/** 清理已完成的子会话（正在运行的不删），返回删除数量 */
export const cleanupChildSessions = () => invoke<number>('cleanup_child_sessions')

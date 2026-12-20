//! 内置工具注册表。
//!
//! 与插件工具的区别：内置工具不需要 sidecar、不需要端口，由 `run_tool` 直接调用内部函数；
//! 但**对模型完全等价**——都只是 tools 数组里的一项，模型分不清也不需要分清。
//!
//! 适用场景：确定性、无外部依赖的小工具（时间日期、计算器、会话检索…）。
//! 需要独立进程或外部依赖的（浏览器、OCR、外部 API）应当做成插件。

use crate::plugin::UiField;
use serde_json::{json, Value as Json};
use tauri::{AppHandle, Manager};

/// 一个内置工具：声明（给模型看）+ 名字（给路由用）
pub struct BuiltinTool {
    /// 工具名；模型在 tool_calls 里返回的 function.name
    pub name: &'static str,
    /// 给模型看的工具说明
    pub description: &'static str,
    /// 参数 JSON Schema
    pub parameters: Json,
}

/// 一个工具的来源
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolOrigin {
    /// 内置：不需要 sidecar，由 `run_tool` 直接调内部函数
    Builtin,
    /// 某个插件声明的（存插件 id，不含 "plugin:" 前缀）
    Plugin(String),
}

/// 统一的工具规格：内置工具与插件声明的工具共用这一份描述。
///
/// 以前这两个来源各有一个同构结构体（`BuiltinTool` / `plugin::ToolDef`）、
/// 各有一个"生产 tools 数组"的函数，同一个概念两套说法，改一处容易漏另一处。
/// 现在只有这一份：`下发给模型`、`设置页列清单`、`调用路由` 全都基于它。
#[derive(Debug, Clone)]
pub struct ToolSpec {
    /// 工具名；模型在 tool_calls 里返回的 function.name
    pub name: String,
    /// 给模型看的工具说明
    pub description: String,
    /// 参数 JSON Schema
    pub parameters: Json,
    /// 运行参数声明（超时/重试等），供设置页渲染。
    /// 插件工具来自 `ToolDef.config_ui`；内置工具留空——核心会统一兜底补上通用超时字段。
    pub config_ui: Vec<UiField>,
    /// 来自内置还是某个插件
    pub origin: ToolOrigin,
    /// 该工具会产出供模型观看的图像（视觉注入，video-tool）
    pub vision_output: bool,
}

impl ToolSpec {
    /// 转成 OpenAI tools 数组里的一项
    pub fn to_openai(&self) -> Json {
        json!({
            "type": "function",
            "function": {
                "name": self.name,
                "description": self.description,
                "parameters": self.parameters,
            }
        })
    }
}

/// 内置工具执行上下文。
/// 只持有 `AppHandle`：会话数据、配置、插件等都由工具按需从 `app.state::<AppState>()` 取，
/// 避免工具反向依赖整个 AppState、也避免长时间握住锁。
pub struct BuiltinCtx {
    pub app: AppHandle,
    /// 正在对话的这条会话 id。检索历史时要排除它——它的内容已经在上下文里了。
    pub conv_id: String,
    /// 本轮的取消标志（工具第二批）：present_interactive 等用户期间要能被「停止」
    /// 打断，不能死等 5 分钟超时。顶层 = 全局标志，子会话 = 自己的标志。
    pub cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// 静默子会话（P2 §10.4）：不提供交互卡片——没有人看也没人回答，D3。
    pub quiet: bool,
}

/// 全部内置工具。
///
/// 挑选原则：**确定性高、返回干净、模型容易判断该不该调**——
/// 联网搜索那类结果噪音大的工具当年效果不稳，根因就是"模型不知道该不该调 + 结果灌回上下文"。
pub fn builtin_tools() -> Vec<BuiltinTool> {
    let mut tools = vec![
        BuiltinTool {
            name: "get_datetime",
            description: "获取当前本地日期与时间（含星期）。当用户问“今天/现在/这周/最近”等与时间有关的问题，或需要知道当前日期才能回答时调用。无参数。",
            parameters: json!({ "type": "object", "properties": {}, "required": [] }),
        },
        BuiltinTool {
            name: "calculator",
            description: "计算数学表达式，支持 + - * / % ^ 与括号，例如 (12+8)*3/2、2^10。需要精确算数时调用，不要自己心算。",
            parameters: json!({
                "type": "object",
                "properties": {
                    "expression": { "type": "string", "description": "要计算的数学表达式，如 (12+8)*3/2" }
                },
                "required": ["expression"]
            }),
        },
        BuiltinTool {
            name: "search_conversations",
            description: "在历史对话记录里按关键词检索，返回匹配的消息片段。当用户提到“之前说过/上次聊过/我记得”等需要回忆过去对话内容时调用。\
             **默认只检索你当前所在的这条对话**；要找别的对话里的内容传 scope=others，都要传 scope=all。\
             可按时间过滤：days=最近 N 天（如 3），或 since / until 填日期（形如 2026-10-14）。\
             当前会话没命中时会自动放宽到全部对话。完全本地，不联网。",
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "检索关键词或短语，多个词用空格分隔（如“电影 诺兰”）。**只填关键词，不要填整句话**——整句很难命中" },
                    "scope": { "type": "string", "enum": ["current", "others", "all"], "description": "检索范围：current=仅你当前所在的这条对话（默认）；others=仅其他对话；all=全部对话（当前对话的排在前面）" },
                    "days": { "type": "integer", "description": "只看最近 N 天内更新过的对话（如 3 表示最近三天）。与 since/until 二选一，优先用这个" },
                    "since": { "type": "string", "description": "起始日期，形如 2026-10-14（含当天）。**别填时间戳**，只填日期" },
                    "until": { "type": "string", "description": "截止日期，形如 2026-10-18（含当天）。与 since 搭配可框定一个区间" },
                    "limit": { "type": "integer", "description": "最多返回几条，默认 5，**上限 20**（填更大也按 20 算）" }
                },
                "required": ["query"]
            }),
        },
        BuiltinTool {
            name: "read_conversation_steps",
            description: "读取某条历史对话里的**工具调用记录**（当时调用了哪些工具、参数与结果）。想知道“做过什么”时用这个；想知道“说过什么”用 search_conversations 或 read_conversation。完全本地，不联网。",
            parameters: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "对话 id，取自 search_conversations 的返回结果" },
                    "name": { "type": "string", "description": "只看某个工具的调用，如 generate_image；省略则全部" },
                    "turn_id": { "type": "string", "description": "只看某一轮的记录；省略则整条对话" },
                    "source": { "type": "string", "description": "agent（模型自主调用）或 manual（手动生图/生视频）；省略则都要" },
                    "offset": { "type": "integer", "description": "从第几条开始（从 0 起）；上一次返回里会给出继续读取的 offset" },
                    "limit": { "type": "integer", "description": "最多返回几条，默认 10，**上限 30**（填更大也按 30 算）" }
                },
                "required": ["id"]
            }),
        },
        BuiltinTool {
            name: "read_conversation",
            description: "读取某条历史对话的内容（按段返回原文）。先用 search_conversations 找到对话的 id，再用这个工具读取。\
            一次最多返回约 6000 字（够 1–3 段），并给出下一段的 offset，继续读即可。完全本地，不联网。",
            parameters: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "对话 id，取自 search_conversations 的返回结果" },
                    "offset": { "type": "integer", "description": "从第几段开始读（从 0 起）；上一次返回里会给出继续读取的 offset。省略则从头读" }
                },
                "required": ["id"]
            }),
        },
        BuiltinTool {
            name: "generate_image",
            description: "根据文字描述生成一张图片，并把图片展示给用户。当用户要求“画一张/生成图片/配图/把这段变成插画/按这张图生成或改造”时调用。若本轮对话里用户附带了图片，那张图会自动作为参考图（用于变体、风格迁移或改造），一般无需手动填写图片参数。",
            parameters: json!({
                "type": "object",
                "properties": {
                    "prompt": { "type": "string", "description": "图片描述，越具体越好（主体、风格、构图、光线等）" },
                    "size": { "type": "string", "description": "尺寸，形如 1024x1024 / 1024x1536 / 1536x1024；默认 1024x1024" },
                    "images": { "type": "array", "items": { "type": "string" }, "description": "参考图（可选）：本轮用户附带的图片会被自动用作参考，通常不必手动填" }
                },
                "required": ["prompt"]
            }),
        },
        BuiltinTool {
            name: "generate_video",
            description: "根据文字描述生成一段视频，并把视频展示给用户。当用户明确要求“生成视频/做个短片/把这段描述拍成视频”时调用。可附带图片作为参考（images），或用首帧/尾帧控制起止画面（first_frame/last_frame）。生成的是新视频，不是编辑已有视频。",
            parameters: json!({
                "type": "object",
                "properties": {
                    "prompt": { "type": "string", "description": "视频描述，越具体越好（主体、动作、风格、光线、镜头运动等）" },
                    "size": { "type": "string", "description": "分辨率/规格，形如 720P；按服务默认时可省略" },
                    "seconds": { "type": "string", "description": "时长（秒），形如 5；按服务默认时可省略" },
                    "images": { "type": "array", "items": { "type": "string" }, "description": "参考图的公网 URL 或图片链接列表（可选）" },
                    "first_frame": { "type": "string", "description": "首帧图片 URL（可选），与 last_frame 至少给一个则走首尾帧模式" },
                    "last_frame": { "type": "string", "description": "尾帧图片 URL（可选）" }
                },
                "required": ["prompt"]
            }),
        },
        BuiltinTool {
            name: "upload_image",
            description: "把本地/内联图片上传到公网图床，换回可公开访问的 https URL。由系统在生成图片/视频需要公网参考图时自动调用。",
            parameters: json!({
                "type": "object",
                "properties": {
                    "images": { "type": "array", "items": { "type": "string" }, "description": "待上传的图片（data URL 或本地路径）" },
                    "host": { "type": "object", "description": "图床配置（endpoint / 文件字段 / URL 路径 / 鉴权方式）" }
                },
                "required": ["images", "host"]
            }),
        },
        BuiltinTool {
            name: "create_plan",
            description: "为当前任务创建一份执行计划（总目标 + 分步待办），**会整体替换已有计划**。\
                接到需要多个步骤才能完成的任务时，先用它把步骤列出来再动手；\
                之后每完成一步、或改变做法，用 update_todo 同步状态。一步能答完的简单问题不要建计划。",
            parameters: json!({
                "type": "object",
                "properties": {
                    "goal": { "type": "string", "description": "这次任务的总目标，一句话" },
                    "todos": { "type": "array", "items": { "type": "string" }, "description": "分步待办，按执行顺序排列，每条一句话（最多 20 条，多余会被截断）" }
                },
                "required": ["goal"]
            }),
        },
        BuiltinTool {
            name: "update_todo",
            description: "更新计划里一条待办的状态或文字：开始做某一步标 in_progress，做完标 done，放弃标 cancelled。\
                要增删步骤或改变整体顺序时，改用 create_plan 重建整份计划，不要逐条硬改。\
                id 就是计划列表里每条前面的序号。",
            parameters: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "integer", "description": "待办编号（计划列表里每条前的序号）" },
                    "status": { "type": "string", "enum": ["pending", "in_progress", "done", "cancelled"], "description": "新状态" },
                    "text": { "type": "string", "description": "可选：顺带修改这条待办的文字" }
                },
                "required": ["id"]
            }),
        },
        BuiltinTool {
            name: "read_skill",
            description: "读取一个技能的完整内容（正文或参考文件）。系统提示的技能清单里，\
                与用户需求匹配的技能在采用前必须先用它读全文再照做；\
                传一个不存在的触发名则返回全部可用触发名的清单。",
            parameters: json!({
                "type": "object",
                "properties": {
                    "trigger": { "type": "string", "description": "技能触发名（斜杠命令去掉 /，如 translate）" },
                    "file": { "type": "string", "description": "可选：技能包里的参考文件相对路径（如 references/base.txt）；省略则读 SKILL.md 正文并附带参考文件清单" }
                },
                "required": ["trigger"]
            }),
        },
        BuiltinTool {
            name: "spawn_session",
            description: "把一个自包含的子任务委派给独立的子助手执行，拿到它的最终结果文本。\
                子助手**看不到当前对话**——task 必须写全：背景、目标、期望的产出格式。\
                相互独立的子任务（如分别调研几个主题）应在同一轮里发出多个 spawn_session，它们会并行执行，\
                最后你汇总各结果作答。不要委派需要当前对话上下文的任务；\
                不要委派生成图片/视频（子助手没有媒体能力），也尽量不要再让子助手继续委派（有层数限制）。",
            parameters: json!({
                "type": "object",
                "properties": {
                    "task": { "type": "string", "description": "自包含的子任务描述：背景 + 目标 + 期望产出格式" },
                    "title": { "type": "string", "description": "可选：子任务标题（用户在子任务列表里看到的名字），缺省取 task 前 20 字" },
                    "wait": { "type": "boolean", "description": "缺省 true=同步等结果；false=立即返回子任务 id，之后用 check_session(id, wait=true) 取结果——多个独立子任务用 wait=false 同批派出可真并行" }
                },
                "required": ["task"]
            }),
        },
        BuiltinTool {
            name: "remember",
            description: "把一条**稳定的事实或用户偏好**写入长期记忆（跨会话生效，新对话也自动知道）。\
                只记值得长期记住的：用户偏好、身份信息、长期目标、重要决定。\
                不记：一次性的任务细节、闲聊内容、正在进行的对话里就有的信息。\
                记忆用户可在设置里查看和删除。写入前先 list_memories 查重（重复的会被告知）。",
            parameters: json!({
                "type": "object",
                "properties": {
                    "fact": { "type": "string", "description": "一条完整、自包含的事实陈述（≤500 字）。要脱离原对话也能读懂，如「用户偏好深色主题」而不是「用户喜欢那个」" }
                },
                "required": ["fact"]
            }),
        },
        BuiltinTool {
            name: "list_memories",
            description: "查看长期记忆。带 query 按关键词过滤（多词为 AND），不带则按更新时间倒序列出。\
                用户提到个人偏好、历史决定、身份信息时先查这里，命中即可直接引用，不用再问。",
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "检索关键词，多个词用空格分隔；省略则列出最近的" },
                    "limit": { "type": "integer", "description": "最多返回几条，默认 5，上限 20" }
                },
                "required": []
            }),
        },
        BuiltinTool {
            name: "forget",
            description: "删除一条长期记忆（用户明确要求忘记某事，或发现记忆过时/有误时用）。\
                id 来自 list_memories 的返回。删除前先确认内容确实是该删的。",
            parameters: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "integer", "description": "记忆编号（list_memories 返回的 # 序号）" }
                },
                "required": ["id"]
            }),
        },
        BuiltinTool {
            name: "check_session",
            description: "查询或等待子任务的状态与结果（配合 spawn_session 的 wait=false 异步派发）。\
                wait=true 会阻塞等到完成或超时（默认 120 秒，可调 timeout_secs）；返回运行中/最终结果/失败原因。",
            parameters: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "子任务 id（spawn_session 返回的）" },
                    "wait": { "type": "boolean", "description": "true=等待完成（默认 false 只查状态）" },
                    "timeout_secs": { "type": "integer", "description": "wait=true 时的等待上限，默认 120，上限 600" }
                },
                "required": ["id"]
            }),
        },
        BuiltinTool {
            name: "message_to_session",
            description: "给**自己派出的子任务**追加一条指令再跑一轮（多轮协作：子任务能看到自己之前的进展）。\
                reset=true 清空子任务的对话记录重新开始（保留任务外壳）。",
            parameters: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "子任务 id" },
                    "text": { "type": "string", "description": "追加的指令：说清这一轮要它做什么、期望什么产出" },
                    "reset": { "type": "boolean", "description": "可选：清空子任务历史重新开始" }
                },
                "required": ["id", "text"]
            }),
        },
        BuiltinTool {
            name: "stop_session",
            description: "强制停止一个**自己派出的、确认已经卡死的**子任务（严重错误、死循环、委派明确不再需要时才用）。\
                防误杀守则：check_session 超时**不等于**卡死——超时只说明子任务还在忙；\
                必须先用 check_session(wait=false) 看它最新状态，确认真卡死再停。\
                对已结束的子任务调用是无害的 no-op。",
            parameters: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "要停止的子任务 id（spawn_session 返回的）" }
                },
                "required": ["id"]
            }),
        },
        BuiltinTool {
            name: "capture_screen",
            description: "截取屏幕画面给自己「看」。用户提到“看看我的屏幕/截个屏/我这里显示什么/帮我看这个报错”\
                等需要你亲眼看到屏幕内容时调用。整屏截取不传任何参数；要看某一块就传 x/y/width/height\
                （**所选显示器截图的局部坐标**，0,0 = 该截图左上角）。多显示器用 display_index 选屏。\
                截图存为 PNG；已配置视觉模型时画面会自动注入给你分析。\
                截屏涉及隐私，调用前会征求用户确认（设置里可按工具关掉）。",
            parameters: json!({
                "type": "object",
                "properties": {
                    "display_index": { "type": "integer", "description": "显示器序号，0 = 主屏（默认）；多显示器时用" },
                    "x": { "type": "integer", "description": "区域左上角 x（局部坐标）；与 y/width/height 必须四个同时出现" },
                    "y": { "type": "integer", "description": "区域左上角 y" },
                    "width": { "type": "integer", "description": "区域宽（像素，>0）" },
                    "height": { "type": "integer", "description": "区域高（像素，>0）" }
                },
                "required": []
            }),
        },
        BuiltinTool {
            name: "present_interactive",
            description: "在聊天里渲染一张 Markdown 卡片，并可附一个问题等用户回答后继续。\
                用在你确实需要用户**看**内容并/或**做选择**才能继续的时候：方案确认、二选一、\
                缺参数要用户补、重要操作前确认等。纯展示（不带 interaction）也会等你看完再继续。\
                interaction.type：text=自由输入；select=单选；multiselect=多选（两者必须给 2-10 个 options）。\
                调用会阻塞到用户回答或超时（默认 5 分钟，可在工具运行参数里调）；\
                超时/用户取消都会明确告知——**不要臆测答案**，基于已有信息继续。",
            parameters: json!({
                "type": "object",
                "properties": {
                    "content": { "type": "string", "description": "卡片正文（Markdown）。把要用户看的内容完整写在这里" },
                    "title": { "type": "string", "description": "可选：卡片标题（一句话）" },
                    "interaction": {
                        "type": "object",
                        "properties": {
                            "type": { "type": "string", "enum": ["text", "select", "multiselect"], "description": "交互类型" },
                            "prompt": { "type": "string", "description": "要问用户的问题或指令" },
                            "options": { "type": "array", "items": { "type": "string" }, "description": "select/multiselect 的选项（2-10 个）；text 不需要" }
                        },
                        "required": ["type", "prompt"]
                    }
                },
                "required": ["content"]
            }),
        },
        BuiltinTool {
            name: "scratch_write",
            description: "把工作便签写入当前会话的草稿区（按会话隔离、跨轮保留，\
                上下文压缩也不会丢里面的内容）。用途：长任务中记住中间发现——\
                文件路径与行号、关键数值、结论、待办。带 id 为更新既有便签，不带为新增；\
                上限 10 条，满了先用 scratch_clear 腾位置。",
            parameters: json!({
                "type": "object",
                "properties": {
                    "content": { "type": "string", "description": "便签内容（≤2000 字符），一条只记一件事" },
                    "title": { "type": "string", "description": "可选：短标题，便于扫读" },
                    "id": { "type": "integer", "description": "可选：更新指定便签（scratch_list 里的 # 序号）；省略则新增" }
                },
                "required": ["content"]
            }),
        },
        BuiltinTool {
            name: "scratch_list",
            description: "查看当前会话的全部工作便签。继续之前的任务前先列一次，恢复上下文。",
            parameters: json!({ "type": "object", "properties": {}, "required": [] }),
        },
        BuiltinTool {
            name: "scratch_clear",
            description: "删除工作便签：传 id 删单条，省略则清空全部。任务完成或便签过时时清理。",
            parameters: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "integer", "description": "可选：只删这一条；省略则清空全部" }
                },
                "required": []
            }),
        },
        BuiltinTool {
            name: "think",
            description: "先外部化你的思考再行动：分解步骤、评估方案、检查遗漏、复盘刚才的结果。\
                无任何副作用、不产生输出——纯粹给你的推理留出空间。复杂任务的关键动作前使用。",
            parameters: json!({
                "type": "object",
                "properties": {
                    "thought": { "type": "string", "description": "你的思考内容" }
                },
                "required": ["thought"]
            }),
        },
        BuiltinTool {
            name: "run_command",
            description: "在工作空间内执行一条 Windows 命令（编译、测试、git 等），返回退出码与输出。\
                命令有真实副作用（会改文件、联网、删东西），默认需要用户审批后才执行。\
                cwd 相对工作空间且不得越界；输出超长会保存为文件并返回路径；\
                超时（默认 60 秒，上限 300）进程被终止。一次只执行一条命令，多次调用间不保持目录或环境状态。",
            parameters: json!({
                "type": "object",
                "properties": {
                    "command": { "type": "string", "description": "要执行的命令，如 cargo test、git status" },
                    "cwd": { "type": "string", "description": "可选：工作目录（相对工作空间，如 src）；省略则为工作空间根目录" },
                    "timeout_secs": { "type": "integer", "description": "超时秒数，默认 60，上限 300；超时进程被终止" }
                },
                "required": ["command"]
            }),
        },
        BuiltinTool {
            name: "kb_save",
            description: "把值得长期沉淀的**文档内容**存入知识库（跨会话、语义化检索）。\
                适合：文档要点、技术方案、FAQ、踩坑记录、参考资料。\
                一条一个主题（300-2000 字），大文档请拆成多条分别入库；\
                跨会话的简短事实用 remember，会话内草稿用 scratch——不要混用。",
            parameters: json!({
                "type": "object",
                "properties": {
                    "title": { "type": "string", "description": "条目标题（一句话概括主题）" },
                    "content": { "type": "string", "description": "条目正文（≤4000 字，自包含：脱离原对话也能读懂）" },
                    "source": { "type": "string", "description": "可选：来源（文件路径 / URL）" }
                },
                "required": ["title", "content"]
            }),
        },
        BuiltinTool {
            name: "kb_search",
            description: "在知识库里语义化检索（向量 + 关键词混合）：不精确匹配关键词也能按含义命中。\
                任务涉及已沉淀的文档/方案/FAQ 时先查这里。",
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "检索内容（自然语言短语或关键词）" },
                    "limit": { "type": "integer", "description": "最多返回几条，默认 5，上限 20" }
                },
                "required": ["query"]
            }),
        },
        BuiltinTool {
            name: "kb_delete",
            description: "删除一条知识库内容（过时或有误时用）。id 来自 kb_search 的返回。",
            parameters: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "integer", "description": "条目编号（kb_search 返回的 # 序号）" }
                },
                "required": ["id"]
            }),
        },
    ];
    tools.extend(crate::file_io::file_tools());
    tools
}

/// 内置工具的统一规格（与插件工具同一份 `ToolSpec`，可直接拼接）。
///
/// upload_image 是系统内部按需调用的公共设施：模型手里没有真实可填的图片地址，
/// 暴露给它只会诱导填出语法合法但无法下载的假 URL，故不下发给模型。
pub fn builtin_tool_specs() -> Vec<ToolSpec> {
    builtin_tools()
        .into_iter()
        .filter(|t| t.name != "upload_image")
        .map(|t| ToolSpec {
            name: t.name.to_string(),
            description: t.description.to_string(),
            parameters: t.parameters,
            // 内置工具的运行参数由核心统一兜底（见 lib.rs 的 core_tool_fields），此处不逐个声明
            config_ui: Vec::new(),
            origin: ToolOrigin::Builtin,
            // capture_screen 产出截图（工具第二批）：走视觉注入链，与视频帧图同路；
            // 其余内置工具不产图
            vision_output: t.name == "capture_screen",
        })
        .collect()
}

/// 是否存在同名内置工具。用于在执行前先判断"模型调用的工具是否存在"，
/// 避免把模型幻觉出的工具名（如 web_search）当成真工具去"执行"。
pub fn has_builtin(name: &str) -> bool {
    builtin_tools().iter().any(|t| t.name == name)
}

/// 执行内置工具。
/// 返回 `Some(结果字符串)` = 命中内置工具；`None` = 不是内置工具，交给插件 sidecar 路由。
pub async fn run_builtin(name: &str, args: &Json, ctx: &BuiltinCtx) -> Option<String> {
    match name {
        "get_datetime" => Some(current_datetime()),
        "calculator" => Some(eval_calculator(args)),
        "search_conversations" => Some(ctx.search_conversations(args)),
        "read_conversation" => Some(ctx.read_conversation(args)),
        "read_conversation_steps" => Some(ctx.read_conversation_steps(args)),
        "generate_image" => Some(generate_image_tool(&ctx.app, args).await),
        "generate_video" => Some(generate_video_tool(&ctx.app, args).await),
        "upload_image" => Some(upload_image_tool(&ctx.app, args).await),
        "create_plan" => Some(ctx.create_plan(args)),
        "update_todo" => Some(ctx.update_todo(args)),
        "read_skill" => Some(ctx.read_skill(args)),
        // 递归点（run_builtin → spawn_session → run_conversation → run_builtin）：
        // 装箱擦除内层 future 的具体类型，Send 与大小才可证明——async 递归的标准解法。
        "spawn_session" => {
            let fut: std::pin::Pin<Box<dyn std::future::Future<Output = String> + Send + '_>> =
                Box::pin(ctx.spawn_session(args));
            Some(fut.await)
        }
        "check_session" => Some(ctx.check_session(args).await),
        "message_to_session" => Some(ctx.message_to_session(args).await),
        "stop_session" => Some(ctx.stop_session(args).await),
        "capture_screen" => Some(ctx.capture_screen(args).await),
        "present_interactive" => Some(ctx.present_interactive(args).await),
        "scratch_write" => Some(ctx.scratch_write(args)),
        "scratch_list" => Some(ctx.scratch_list()),
        "scratch_clear" => Some(ctx.scratch_clear(args)),
        "think" => Some(ctx.think_tool(args)),
        "run_command" => Some(ctx.run_command_tool(args).await),
        "kb_save" => Some(ctx.kb_save(args).await),
        "kb_search" => Some(ctx.kb_search(args).await),
        "kb_delete" => Some(ctx.kb_delete(args)),
        "remember" => Some(ctx.remember(args)),
        "list_memories" => Some(ctx.list_memories(args)),
        "forget" => Some(ctx.forget(args)),
        // 文件类工具交给独立模块处理（read_file / read_clipboard / glob / search_content 等）
        _ => crate::file_io::run_file_tool(name, args, ctx),
    }
}

/// 上传图床工具：把本地/内联图上传到公网图床，换回可公开访问的 https URL。
/// 由系统在生图/生视频需要公网参考图时**按需自动调用**（模型不可见）。
/// 返回 JSON：成功 `{"urls":[...]}`（与入参 images 同序），失败 `{"error":"..."}`。
/// 调用即产生自己的 start/done 步骤记录——"过程里有没有这一步"就是"有没有用图床"的答案。
pub(crate) async fn upload_image_tool(app: &AppHandle, args: &Json) -> String {
    let images: Vec<String> = args
        .get("images")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    if images.is_empty() {
        return json!({ "error": "上传图床失败：缺少 images 参数" }).to_string();
    }
    let host: crate::config::ImageHostConfig =
        match serde_json::from_value(args.get("host").cloned().unwrap_or(Json::Null)) {
            Ok(h) => h,
            Err(_) => return json!({ "error": "上传图床失败：图床参数非法" }).to_string(),
        };
    if host.endpoint.trim().is_empty() {
        return json!({ "error": "上传图床失败：图床 endpoint 为空" }).to_string();
    }
    let started = std::time::Instant::now();
    // 步骤记录：start（图片只给摘要，避免 2MB 的 data URL 进事件）
    crate::events::emit_step(
        app,
        "start",
        "upload_image",
        "manual",
        json!({
            "host": host.name,
            "images": images.iter().map(|s| crate::commands_media::img_summary(s)).collect::<Vec<_>>()
        }),
    );
    let mut urls: Vec<String> = Vec::with_capacity(images.len());
    // upload_image 是系统内部按需调用的公共设施（不下发给模型，设置页也不列出），
    // 所以它拿不到用户配置，走默认上限：图床上传 30 秒，与历来一致。
    let limits = crate::config::ToolLimits::default();
    for img in &images {
        match crate::provider::upload_image_to_host(&host, img, limits).await {
            Ok(u) => urls.push(u),
            Err(e) => {
                let msg = format!("上传图床失败：{}", e);
                crate::events::emit_step(app, "error", "upload_image", "manual", json!({ "error": msg }));
                return json!({ "error": msg }).to_string();
            }
        }
    }
    crate::events::emit_step(
        app,
        "done",
        "upload_image",
        "manual",
        json!({
            "host": host.name,
            "result": format!("已解析 {} 张图", urls.len()),
            "urls": urls.iter().map(|s| crate::commands_media::img_summary(s)).collect::<Vec<_>>(),
            "ms": started.elapsed().as_millis() as u64
        }),
    );
    json!({ "urls": urls }).to_string()
}

/// 生视频工具：走与「视频模式」完全相同的链路（同一套视频能力槽 + 图床解析 + 异步轮询），
/// 产出通过 `video://result` 事件交给前端展示并落库。
async fn generate_video_tool(app: &AppHandle, args: &Json) -> String {
    let prompt = args
        .get("prompt")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if prompt.is_empty() {
        return "生视频失败：缺少 prompt 参数".to_string();
    }
    // 可选的尺寸 / 时长，拼成附加参数字符串（与界面动态参数同构）
    let mut extra = serde_json::Map::new();
    if let Some(s) = args.get("size").and_then(|v| v.as_str()) {
        if !s.trim().is_empty() {
            extra.insert("size".to_string(), json!(s.trim()));
        }
    }
    if let Some(s) = args.get("seconds").and_then(|v| v.as_str()) {
        if !s.trim().is_empty() {
            extra.insert("seconds".to_string(), json!(s.trim()));
        }
    }
    let params = if extra.is_empty() {
        None
    } else {
        Some(serde_json::Value::Object(extra).to_string())
    };

    let images: Vec<String> = args
        .get("images")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    let first = args.get("first_frame").and_then(|v| v.as_str());
    let last = args.get("last_frame").and_then(|v| v.as_str());

    // 生效模式 = 视频（工具所属模式），供图床按"视频模式的参数"取值
    match crate::commands_media::do_generate_video(
        app,
        prompt,
        params.as_deref(),
        &images,
        first,
        last,
        crate::config::MediaMode::Video,
    )
    .await
    {
        Ok(url) => format!(
            "视频已成功生成，并已展示给用户（地址：{}）。不要再重复调用本工具生成同一段视频，直接告诉用户视频已生成即可。",
            url
        ),
        Err(e) => format!("生视频失败：{}", e),
    }
}

/// 生图工具：走与「绘画模式」完全相同的链路（同一套绘画能力槽 + 图床解析），
/// 产出通过 `chat://media` 事件交给前端展示并落库。
async fn generate_image_tool(app: &AppHandle, args: &Json) -> String {
    let prompt = args
        .get("prompt")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if prompt.is_empty() {
        return "生图失败：缺少 prompt 参数".to_string();
    }
    let size = args
        .get("size")
        .and_then(|v| v.as_str())
        .unwrap_or("1024x1024")
        .to_string();
    // 参考图：后端已在 run_conversation 把用户本轮附件注入到 args["images"]，
    // 这里必须读出来传给 do_generate_image —— 否则生图工具永远是纯文生图，
    // 与手动绘图"附参考图即图生图"的行为不一致。
    let images: Vec<String> = args
        .get("images")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect())
        .unwrap_or_default();

    // 生效模式 = 绘图（工具所属模式），供图床按"绘图模式的参数"取值
    match crate::commands_media::do_generate_image(app, prompt, &size, images, crate::config::MediaMode::Image)
        .await
    {
        Ok(v) => {
            // 让前端把图显示出来（工具产出也要进对话，而不只是回给模型看）
            crate::events::emit_media(app, "image", v.clone());
            // 注意：返回结构是 MediaResult { kind, value }，**没有 url 字段**。
            // 早先按 url 取值恒为空，回给模型"服务没有返回图片地址"，导致它反复重试多出好几张图。
            let kind = v.get("kind").and_then(|x| x.as_str()).unwrap_or("");
            let value = v.get("value").and_then(|x| x.as_str()).unwrap_or("");
            // 必须明确告知"已展示给用户、不要重复生成"，否则模型看不到 URL 就会再生成一次
            match kind {
                "url" => format!(
                    "图片已成功生成，并已展示给用户（地址：{}）。不要再重复调用本工具生成同一张图，直接告诉用户图已生成即可。",
                    value
                ),
                "b64" => format!(
                    "图片已成功生成，并已展示给用户（base64 数据，长度 {} 字符）。不要再重复调用本工具生成同一张图，直接告诉用户图已生成即可。",
                    value.chars().count()
                ),
                other => format!(
                    "图片已生成并已展示给用户（返回类型：{}）。不要再重复调用本工具生成同一张图。",
                    if other.is_empty() { "未知" } else { other }
                ),
            }
        }
        Err(e) => format!("生图失败：{}", e),
    }
}

// ---------------------------------------------------------------- 时间日期

/// 当前本地时间：`2026-09-30 14:23:05 周三（本地时间，UTC+8）`
fn current_datetime() -> String {
    use chrono::{Datelike, Local, Timelike};
    let now = Local::now();
    let weekday = match now.weekday() {
        chrono::Weekday::Mon => "周一",
        chrono::Weekday::Tue => "周二",
        chrono::Weekday::Wed => "周三",
        chrono::Weekday::Thu => "周四",
        chrono::Weekday::Fri => "周五",
        chrono::Weekday::Sat => "周六",
        chrono::Weekday::Sun => "周日",
    };
    let off = now.offset().local_minus_utc();
    let sign = if off >= 0 { '+' } else { '-' };
    let abs = off.abs();
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02} {}（本地时间，UTC{}{:02}:{:02}）",
        now.year(),
        now.month(),
        now.day(),
        now.hour(),
        now.minute(),
        now.second(),
        weekday,
        sign,
        abs / 3600,
        (abs % 3600) / 60
    )
}

// ---------------------------------------------------------------- 计算器

/// 一个极小的四则/幂运算求值器（递归下降），不引入外部依赖、不做任何系统调用。
/// 只接受数字与 `+ - * / % ^ ( )`、空格、小数点，其它字符一律拒绝。
fn eval_calculator(args: &Json) -> String {
    let expr = args
        .get("expression")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if expr.is_empty() {
        return "计算失败：缺少 expression 参数".to_string();
    }
    if expr.len() > 200 {
        return "计算失败：表达式过长".to_string();
    }
    if !expr
        .chars()
        .all(|c| c.is_ascii_digit() || "+-*/%^(). ".contains(c))
    {
        return format!("计算失败：表达式含不支持的字符：{}", expr);
    }
    let mut p = Parser::new(expr);
    match p.parse_expr() {
        Ok(v) => {
            if !p.rest().trim().is_empty() {
                return format!("计算失败：无法解析的表达式：{}", expr);
            }
            if v.is_nan() || v.is_infinite() {
                return "计算失败：结果无效（除零或溢出）".to_string();
            }
            // 整数结果不带小数点，读起来更干净
            if (v - v.round()).abs() < 1e-9 {
                format!("{}", v.round() as i64)
            } else {
                let s = format!("{:.6}", v);
                s.trim_end_matches('0').trim_end_matches('.').to_string()
            }
        }
        Err(e) => format!("计算失败：{}（表达式：{}）", e, expr),
    }
}

struct Parser<'a> {
    s: &'a str,
    i: usize,
}

impl<'a> Parser<'a> {
    fn new(s: &'a str) -> Self {
        Self { s, i: 0 }
    }

    fn rest(&self) -> &'a str {
        &self.s[self.i..]
    }

    fn skip_ws(&mut self) {
        while self.i < self.s.len() && self.s.as_bytes()[self.i] == b' ' {
            self.i += 1
        }
    }

    fn eat(&mut self, c: char) -> bool {
        self.skip_ws();
        if self.s[self.i..].starts_with(c) {
            self.i += c.len_utf8();
            true
        } else {
            false
        }
    }

    fn parse_expr(&mut self) -> Result<f64, String> {
        let mut v = self.parse_term()?;
        loop {
            if self.eat('+') {
                v += self.parse_term()?;
            } else if self.eat('-') {
                v -= self.parse_term()?;
            } else {
                return Ok(v);
            }
        }
    }

    fn parse_term(&mut self) -> Result<f64, String> {
        let mut v = self.parse_unary()?;
        loop {
            if self.eat('*') {
                v *= self.parse_unary()?;
            } else if self.eat('/') {
                let d = self.parse_unary()?;
                if d == 0.0 {
                    return Err("除零".to_string());
                }
                v /= d;
            } else if self.eat('%') {
                let d = self.parse_unary()?;
                if d == 0.0 {
                    return Err("取模零".to_string());
                }
                v %= d;
            } else {
                return Ok(v);
            }
        }
    }

    fn parse_unary(&mut self) -> Result<f64, String> {
        if self.eat('-') {
            return Ok(-self.parse_unary()?);
        }
        if self.eat('+') {
            return self.parse_unary();
        }
        self.parse_power()
    }

    /// `^` 右结合（2^3^2 = 2^(3^2)）
    fn parse_power(&mut self) -> Result<f64, String> {
        let base = self.parse_primary()?;
        if self.eat('^') {
            let exp = self.parse_power()?;
            return Ok(base.powf(exp));
        }
        Ok(base)
    }

    fn parse_primary(&mut self) -> Result<f64, String> {
        if self.eat('(') {
            let v = self.parse_expr()?;
            if !self.eat(')') {
                return Err("括号不匹配".to_string());
            }
            return Ok(v);
        }
        self.skip_ws();
        let start = self.i;
        while self.i < self.s.len() {
            let b = self.s.as_bytes()[self.i];
            if b.is_ascii_digit() || b == b'.' {
                self.i += 1;
            } else {
                break;
            }
        }
        if start == self.i {
            return Err("缺少数字".to_string());
        }
        self.s[start..self.i]
            .parse::<f64>()
            .map_err(|_| "数字格式错误".to_string())
    }
}

// ---------------------------------------------------------------- 会话检索

/// 把 `YYYY-MM-DD` 解析成当天起始 / 结束的毫秒时间戳（本地时区）。
///
/// 只让模型给**日期**，不让它算毫秒时间戳 —— 它算不准，而且时区也容易错。
fn day_edge_ms(s: &str, end_of_day: bool) -> Result<i64, String> {
    use chrono::{NaiveDate, TimeZone};
    let d = NaiveDate::parse_from_str(s, "%Y-%m-%d")
        .map_err(|_| format!("时间格式不对：{}，应形如 2026-10-14", s))?;
    let t = if end_of_day {
        d.and_hms_opt(23, 59, 59).unwrap_or_default()
    } else {
        d.and_hms_opt(0, 0, 0).unwrap_or_default()
    };
    let ldt = chrono::Local
        .from_local_datetime(&t)
        .single()
        .ok_or_else(|| format!("无法确定 {} 对应的本地时间", s))?;
    Ok(ldt.timestamp_millis() + if end_of_day { 999 } else { 0 })
}

impl BuiltinCtx {
    /// 在历史对话里按关键词检索，返回带上下文的片段。
    ///
    /// 走 `LIKE '%词%'` 子串匹配，**不用 FTS5**：试过 FTS5 + trigram，对中文完全无效
    /// （索引是满的，MATCH '你好' 一律 0 条），理由与实测数据见 `db.rs` 顶部的
    /// 「检索：为什么这里没有用 FTS5」——FTS 表已在那次改动里 DROP 掉。
    /// 多词按 AND 叠加，一个都没命中时退化为 OR（详见 db.rs）。
    fn search_conversations(&self, args: &Json) -> String {
        let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("").trim();
        if query.is_empty() {
            return "检索失败：缺少 query 参数".to_string();
        }
        // 单次注入预算：默认 5 条、上限 20（模型传更大的值也按 20 封顶）
        let limit = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .unwrap_or(5)
            .clamp(1, 20) as usize;

        let c = match crate::db::conn() {
            Ok(c) => c,
            Err(e) => return format!("检索失败：{}", e),
        };

        // 检索范围。**默认只查当前这条对话** —— 用户说"之前聊过什么"时绝大多数指它
        // （旧实现默认反而是"排除当前会话"，于是问对话记录时总返回别的会话，且模型
        // 分不清哪条是当前，常把别的会话的内容当成"我们的对话"来答）。
        let scope = args
            .get("scope")
            .and_then(|v| v.as_str())
            .unwrap_or("current")
            .trim()
            .to_lowercase();
        let scope = match scope.as_str() {
            "others" | "all" => scope,
            _ => "current".to_string(),
        };
        let (only, exclude): (Option<&str>, Option<&str>) = match scope.as_str() {
            "current" => (Some(self.conv_id.as_str()), None),
            "others" => (None, Some(self.conv_id.as_str())),
            _ => (None, None), // all
        };

        // 当前会话标题：让模型知道"我在哪条对话里"
        let cur_title = {
            let state = self.app.state::<crate::AppState>();
            // 先绑成变量：锁守卫要在 `state` 之前被 drop，否则借用活不过块尾
            let guard = state
                .conversations
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard
                .iter()
                .find(|x| x.id == self.conv_id)
                .map(|x| x.title.clone())
                .unwrap_or_default()
        };
        let cur_name = if cur_title.trim().is_empty() {
            "未命名对话".to_string()
        } else {
            cur_title
        };

        // 时间范围。**不让模型算毫秒时间戳**（它算不准）：只接受「最近 N 天」或 YYYY-MM-DD。
        let day_ms = 86_400_000i64;
        let mut range_desc: Option<String> = None;
        let mut since_ms: Option<i64> = None;
        let mut until_ms: Option<i64> = None;
        if let Some(d) = args.get("days").and_then(|v| v.as_u64()) {
            let d = d.clamp(1, 3650);
            since_ms = Some(crate::store::now_ms() - d as i64 * day_ms);
            range_desc = Some(format!("最近 {} 天", d));
        } else {
            let since_s = args
                .get("since")
                .and_then(|v| v.as_str())
                .map(|s| s.trim())
                .filter(|s| !s.is_empty());
            let until_s = args
                .get("until")
                .and_then(|v| v.as_str())
                .map(|s| s.trim())
                .filter(|s| !s.is_empty());
            if let Some(s) = since_s {
                match day_edge_ms(s, false) {
                    Ok(v) => since_ms = Some(v),
                    Err(e) => return e,
                }
            }
            if let Some(s) = until_s {
                match day_edge_ms(s, true) {
                    Ok(v) => until_ms = Some(v),
                    Err(e) => return e,
                }
            }
            if since_ms.is_some() || until_ms.is_some() {
                range_desc = Some(format!(
                    "{} 至 {}",
                    since_s.unwrap_or("不限"),
                    until_s.unwrap_or("不限")
                ));
            }
        }

        let mut hits = match crate::db::search_conversations(
            &c, query, limit, exclude, only, since_ms, until_ms,
        ) {
            Ok(v) => v,
            Err(e) => return format!("检索失败：{}", e),
        };

        // 自动放宽：只查当前会话却没命中 → 全库再查一次（省模型一轮往返）。
        // 与"多词 AND 落空退化为 OR"是同一套思路：先精准，再放宽。
        let mut widened = false;
        if hits.is_empty() && scope == "current" {
            widened = true;
            hits = match crate::db::search_conversations(
                &c, query, limit, None, None, since_ms, until_ms,
            ) {
                Ok(v) => v,
                Err(e) => return format!("检索失败：{}", e),
            };
        }

        if hits.is_empty() {
            return match &range_desc {
                Some(r) => format!(
                    "在「{}」这个时间范围内没有找到包含「{}」的内容。可以去掉时间条件再试一次。",
                    r, query
                ),
                None => format!(
                    "没有在历史对话里找到包含「{}」的内容（当前会话及全部对话都查过了）。",
                    query
                ),
            };
        }

        // 当前会话的命中排在前面（stable sort，组内保持 updated_at 倒序）
        hits.sort_by_key(|h| if h.id == self.conv_id { 0 } else { 1 });

        let mut lines: Vec<String> = Vec::new();
        for h in hits {
            let title = if h.title.is_empty() {
                "未命名对话"
            } else {
                &h.title
            };
            // 单条片段也截断，避免一条超长正文把上下文撑爆
            let mut sn = h.snippet.clone();
            if sn.chars().count() > 400 {
                sn = sn.chars().take(400).collect::<String>();
                sn.push('…');
            }
            // 带上日期：模型常常需要判断"这是什么时候说的"
            let when = chrono::DateTime::from_timestamp(h.updated_at / 1000, 0)
                .map(|d| d.format("%Y-%m-%d").to_string())
                .unwrap_or_default();
            // 每条都标明**是不是当前会话** —— 模型要靠它区分"我们聊过的"与"别处聊过的"
            let tag = if h.id == self.conv_id { "当前会话" } else { "其他会话" };
            // 有图/视频时标出来：模型一眼能看出这条值得点进去取全文
            let media = if h.has_media { "·含图片/视频" } else { "" };
            // 必须带上 id：模型要靠它调 read_conversation 取全文
            lines.push(format!(
                "- id={} [{}·{}·{}{}] {}",
                h.id, tag, title, when, media, sn
            ));
        }
        let range = if widened {
            "当前会话里没找到，已自动放宽到全部对话".to_string()
        } else {
            match scope.as_str() {
                "current" => "仅当前会话".to_string(),
                "others" => "仅其他会话".to_string(),
                _ => "全部对话（当前会话已排在最前）".to_string(),
            }
        };
        // 时间范围拼进同一行，模型一眼能看到"这次是按什么条件找的"
        let range = match &range_desc {
            Some(r) => format!("{} · 时间：{}", range, r),
            None => range,
        };
        format!(
            "你当前所在的会话：{}（id={}）。\n检索范围：{}\n\n找到 {} 条：\n{}\n\n需要某条的完整内容时，用 read_conversation 并传它的 id；\
             想知道当时调用了哪些工具，用 read_conversation_steps。",
            cur_name,
            self.conv_id,
            range,
            lines.len(),
            lines.join("\n")
        )
    }

    /// 读取一条历史对话的全文。配合 `search_conversations` 使用：先定位，再按需取全文。
    fn read_conversation(&self, args: &Json) -> String {
        let id = args.get("id").and_then(|v| v.as_str()).unwrap_or("").trim();
        if id.is_empty() {
            return "读取失败：缺少 id 参数".to_string();
        }
        let c = match crate::db::conn() {
            Ok(c) => c,
            Err(e) => return format!("读取失败：{}", e),
        };
        // 分段：长对话一次全给会撑爆上下文，也会让模型再次答"看不到全文"，
        // 所以按 offset 一片一片给，并明确告诉它还有没有后续。
        let offset = args
            .get("offset")
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as usize;
        const CHUNK: usize = 6000; // 单段字符上限
        match crate::db::conversation_text(&c, id) {
            Ok(None) => format!("没有找到 id 为 {} 的对话。", id),
            Ok(Some((title, texts))) => {
                if texts.is_empty() {
                    return format!("对话「{}」没有可读取的文字内容。", title);
                }
                let mut out = String::new();
                let mut i = offset.min(texts.len());
                while i < texts.len() && out.chars().count() < CHUNK {
                    out.push_str(&texts[i]);
                    out.push('\n');
                    i += 1;
                }
                if out.trim().is_empty() {
                    return format!("对话「{}」从第 {} 段起没有更多内容了。", title, offset + 1);
                }
                let more = i < texts.len();
                // 读的就是当前这条时明说 —— 否则模型容易把它当成"别处找到的对话"
                let head = if id == self.conv_id {
                    format!("这就是**你当前所在的会话**「{}」。", title)
                } else {
                    format!("这是另一条历史对话「{}」，不是你当前所在的会话。", title)
                };
                format!(
                    "{}\n内容（第 {}–{} 段，共 {} 段）：\n{}{}",
                    head,
                    offset + 1,
                    i,
                    texts.len(),
                    out,
                    if more {
                        format!("\n\n…还有后续，用 offset={} 继续读取", i)
                    } else {
                        String::new()
                    }
                )
            }
            Err(e) => format!("读取失败：{}", e),
        }
    }

    /// 读取一条历史对话的**工具调用记录**。
    ///
    /// 与 `read_conversation` 是两条独立通道：那个给"说过什么"，这个给"做过什么"。
    /// 调用记录刻意不参与全文检索（工具名高度重复，混进去只会淹没结果），
    /// 只在这个按需通道里出现。
    fn read_conversation_steps(&self, args: &Json) -> String {
        let id = args.get("id").and_then(|v| v.as_str()).unwrap_or("").trim();
        if id.is_empty() {
            return "读取失败：缺少 id 参数".to_string();
        }
        let name = args.get("name").and_then(|v| v.as_str()).map(|s| s.trim());
        let turn_id = args.get("turn_id").and_then(|v| v.as_str()).map(|s| s.trim());
        let source = args.get("source").and_then(|v| v.as_str()).map(|s| s.trim());
        let offset = args.get("offset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        let limit = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .unwrap_or(10)
            .clamp(1, 30) as usize;

        let c = match crate::db::conn() {
            Ok(c) => c,
            Err(e) => return format!("读取失败：{}", e),
        };
        let (title, all) = match crate::db::conversation_steps(&c, id) {
            Ok(None) => return format!("没有找到 id 为 {} 的对话。", id),
            Ok(Some(v)) => v,
            Err(e) => return format!("读取失败：{}", e),
        };
        // 按需过滤：工具名 / 轮次 / 来源
        let rows: Vec<&crate::db::StepRow> = all
            .iter()
            .filter(|s| name.map(|n| s.name == n).unwrap_or(true))
            .filter(|s| turn_id.map(|t| s.turn_id == t).unwrap_or(true))
            .filter(|s| source.map(|x| s.source == x).unwrap_or(true))
            .collect();
        if rows.is_empty() {
            return format!("对话「{}」没有符合条件的工具调用记录。", title);
        }

        let end = (offset + limit).min(rows.len());
        let mut lines = Vec::new();
        for (i, s) in rows[offset.min(rows.len())..end].iter().enumerate() {
            let ms = match s.ms {
                Some(ms) => format!("，{}ms", ms),
                None => String::new(),
            };
            // 触发来源用**轮次模式**（chat=模型自主调用，image/video=手动生成）——
            // 与界面工具调用折叠栏的标记同一口径。
            // 不能用 step.source：那是"哪条链路产生的记录"（生图链路恒为 manual），
            // 拿它当"谁发起的"会把模型自主调用误标成手动。
            let trigger = if s.turn_mode == "chat" {
                "模型自主调用"
            } else {
                "手动生成"
            };
            // phase 一并输出：它能直接区分"成功(done)"与"失败(error)"
            let mut line = format!(
                "{}. [{}] {}（{}，{}{}）",
                offset + i + 1,
                s.turn_id,
                s.name,
                trigger,
                s.phase,
                ms
            );
            if let Some(a) = &s.args {
                line.push_str(&format!("\n   参数：{}", a));
            }
            if let Some(r) = &s.result {
                line.push_str(&format!("\n   结果：{}", r));
            }
            if let Some(e) = &s.error {
                line.push_str(&format!("\n   错误：{}", e));
            }
            lines.push(line);
        }
        let more = end < rows.len();
        format!(
            "对话「{}」的工具调用记录（共 {} 条，显示第 {}–{} 条）：\n{}{}",
            title,
            rows.len(),
            offset + 1,
            end,
            lines.join("\n"),
            if more {
                format!("\n\n…还有后续，用 offset={} 继续读取", end)
            } else {
                String::new()
            }
        )
    }

    // ------------------------------------------------------------ 计划工具组（P1）
    // 方案与取舍见 docs/Agent框架升级方案_对标libr-agent.md §八：
    // 只做 create_plan / update_todo 两个写工具，读侧由 run_conversation 的
    // system 注入承担（Plan::to_prompt_block），不设 get_plan 浪费往返。

    /// 读取技能内容（P3 渐进式披露，方案 §9.1）：SKILL.md 全文或指定参考文件。
    ///
    /// 参考文件**按需**用 `file` 参数拉，不在读正文时一次性全给——大型技能包
    /// 的参考内容动辄几千 token，一次性灌回正是渐进披露要消灭的形态。
    /// 触发名不存在时回喂全部可用触发名（错误提示带真实状态，§8.2 纪律）。
    fn read_skill(&self, args: &Json) -> String {
        let trigger = args
            .get("trigger")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_lowercase();
        if trigger.is_empty() {
            return "读取失败：缺少 trigger 参数（技能触发名，斜杠命令去掉 /）".to_string();
        }
        let file = args
            .get("file")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let skills = {
            let state = self.app.state::<crate::AppState>();
            let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
            crate::library::load_skills(&self.app, &cfg).unwrap_or_default()
        };
        let Some(s) = skills.iter().find(|s| s.trigger == trigger) else {
            let names: Vec<&str> = skills.iter().map(|s| s.trigger.as_str()).collect();
            return format!(
                "没有触发名为「{}」的技能。当前可用的触发名：{}。",
                trigger,
                if names.is_empty() {
                    "（技能库为空）".to_string()
                } else {
                    names.join("、")
                }
            );
        };
        if let Some(f) = file {
            let Some(r) = s.refs.iter().find(|r| r.path == f) else {
                let paths: Vec<&str> = s.refs.iter().map(|r| r.path.as_str()).collect();
                return format!(
                    "技能「{}」里没有参考文件 {}。它带的参考文件有：{}。",
                    trigger,
                    f,
                    if paths.is_empty() { "（无）".to_string() } else { paths.join("、") }
                );
            };
            return format!("技能 {} 的参考文件 {}：\n\n{}", s.name, f, r.content);
        }
        let refs_note = if s.refs.is_empty() {
            String::new()
        } else {
            format!(
                "\n\n本技能附带参考文件（需要时用 file 参数逐个读取）：{}",
                s.refs.iter().map(|r| r.path.as_str()).collect::<Vec<_>>().join("、")
            )
        };
        format!("技能「{}」（触发名 {}）的全文：\n\n{}{}", s.name, s.trigger, s.content, refs_note)
    }

    // ------------------------------------------------------------ 子会话委派（P2）
    // 方案 §十：同步语义——建子会话、静默跑完整 agent 循环、把最终文本作为工具结果返回。
    // 并发闸在 AppState.spawn_permits（同批多 spawn 经 P0 并行批天然并发）。

    /// 委派深度上限（§10.5）：子 depth = 父 depth + 1，父深度达到它即拒绝。
    /// 2 = 允许「子再派孙」一层，曾孙被拒——够用且防失控。
    const MAX_SPAWN_DEPTH: u32 = 2;

    /// 把一个自包含子任务委派给隔离子会话执行（方案 §十）。
    ///
    /// 子会话是**真实会话**：完整 Turn 三层、照常落库（quiet 模式不发前端事件，
    /// 过程步骤由 run_conversation 攒回、这里随 Turn 一起写库）——事后可打开检视，
    /// 这是「委派可审计」的全部基础。
    async fn spawn_session(&self, args: &Json) -> String {
        let task = args.get("task").and_then(|v| v.as_str()).unwrap_or("").trim();
        if task.is_empty() {
            return "委派失败：缺少 task 参数。把子任务完整写进去（背景、目标、期望产出格式）——\
                    子助手看不到当前对话，task 写不清楚它就做不对。"
                .to_string();
        }
        let title = {
            let t = args.get("title").and_then(|v| v.as_str()).unwrap_or("").trim();
            if t.is_empty() {
                task.chars().take(20).collect()
            } else {
                t.to_string()
            }
        };

        let state = self.app.state::<crate::AppState>();
        // 深度闸（§10.5）：父深度达上限即拒，回喂说明让模型改为自己做
        let parent_depth = {
            let convs = state.conversations.lock().unwrap_or_else(|e| e.into_inner());
            match convs.iter().find(|x| x.id == self.conv_id) {
                Some(c) => c.depth,
                None => return "委派失败：找不到当前会话".to_string(),
            }
        };
        if parent_depth >= Self::MAX_SPAWN_DEPTH {
            return format!(
                "委派失败：已达最大委派深度（{} 层）。请直接自己完成这个子任务，不要继续委派。",
                Self::MAX_SPAWN_DEPTH
            );
        }

        // 子会话用 chat 槽模型（§10.9 推荐③，与父可能不同槽，可接受）
        let (model, provider_id) = {
            let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
            match cfg.chat.current() {
                Some(s) => (s.model.clone(), s.provider_id.clone()),
                None => return "委派失败：还没有配置对话模型".to_string(),
            }
        };
        let p = match crate::find_provider(&state, &provider_id) {
            Ok(p) => p,
            Err(e) => return format!("委派失败：{}", e),
        };
        if let Err(e) = crate::ensure_plugin_ready(&self.app, &state, &provider_id, &model).await {
            return format!("委派失败：{}", e);
        }

        // 建子会话 → 入列落库（真实会话，主列表过滤靠 parent_id）
        let child_id = crate::store::new_id("c");
        {
            let child = crate::store::Conversation {
                id: child_id.clone(),
                title: title.clone(),
                parent_id: Some(self.conv_id.clone()),
                depth: parent_depth + 1,
                ..Default::default()
            };
            let mut convs = state.conversations.lock().unwrap_or_else(|e| e.into_inner());
            convs.push(child);
        }
        {
            let snapshot = state.conversations.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let _ = crate::store::save_all(&self.app, &snapshot);
        }

        // 并发闸（§10.5）：拿不到槽位排队等（不失败），防止一批 spawn 打爆 provider
        let _permit = match state.spawn_permits.clone().acquire_owned().await {
            Ok(p) => p,
            Err(_) => return "委派失败：并发闸已关闭".to_string(),
        };

        // 子会话消息：极简自我定位 + 自包含任务
        let messages = vec![
            json!({
                "role": "system",
                "content": "你是一个被委派来执行单个子任务的助手。任务描述已给出全部背景；\
                            专注完成它并直接给出最终结果，不要提问（没有人会回答你）。"
            }),
            json!({ "role": "user", "content": task }),
        ];
        // 注册表登记（工具第二批）：stop_session 与前端徽章都靠内存条目。
        // 每次运行发一个**独立** cancel 标志——stop_session 置它，停止按钮经
        // cancel_turn 扇出兜底，两个来源互不干扰。
        let child_cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let entry = std::sync::Arc::new(crate::agent::SpawnEntry {
            status: std::sync::Mutex::new(crate::agent::SpawnStatus::Running),
            title: title.clone(),
            parent: self.conv_id.clone(),
            done: tokio::sync::Notify::new(),
            cancel: child_cancel.clone(),
        });
        {
            let mut reg = state.spawns.lock().unwrap_or_else(|e| e.into_inner());
            reg.insert(child_id.clone(), entry);
        }
        crate::events::emit_child_state(&self.app, &child_id, "running");

        // 经独立任务 + oneshot 通道取结果（spawn_conversation_task 的注释
        // 说明了为什么必须这样切断递归环）。拿不到槽位的排队发生在通道等待期间。
        let rx = crate::agent::spawn_conversation_task(
            self.app.clone(),
            child_id.clone(),
            p.base_url,
            p.api_key,
            model,
            messages,
            child_cancel,
        );

        // wait=false：异步派发（§14.2）——登记后立即返回，后台跑完自动落库+通知。
        // 收尾回填一律走 if_running：stop_session 已把条目标成 Stopped 时不得覆盖。
        let wait = args.get("wait").and_then(|v| v.as_bool()).unwrap_or(true);
        if !wait {
            let app_h = self.app.clone();
            let child = child_id.clone();
            let task_text = task.to_string();
            tauri::async_runtime::spawn(async move {
                let o = match rx.await {
                    Ok(Ok(o)) => o,
                    Ok(Err(e)) => {
                        let msg = format!("子会话执行失败：{}", e);
                        append_child_turn_error(&app_h, &child, &task_text, &msg);
                        set_spawn_status_if_running(
                            &app_h,
                            &child,
                            crate::agent::SpawnStatus::Failed(msg),
                        );
                        return;
                    }
                    Err(_) => {
                        let msg = "子会话任务异常退出（内部通道关闭）".to_string();
                        append_child_turn_error(&app_h, &child, &task_text, &msg);
                        set_spawn_status_if_running(
                            &app_h,
                            &child,
                            crate::agent::SpawnStatus::Failed(msg),
                        );
                        return;
                    }
                };
                let final_text = o.final_text.clone();
                append_child_turn(&app_h, &child, &task_text, o);
                set_spawn_status_if_running(
                    &app_h,
                    &child,
                    crate::agent::SpawnStatus::Done(final_text),
                );
            });
            return format!(
                "子任务已派出：「{}」（id={}）。之后用 check_session（id 传它，wait=true）等待并取回结果；等待期间可以继续其它调用。",
                title, child_id
            );
        }

        let o = match rx.await {
            Ok(Ok(o)) => o,
            Ok(Err(e)) => {
                let msg = format!("子会话执行失败：{}", e);
                append_child_turn_error(&self.app, &child_id, task, &msg);
                set_spawn_status(&self.app, &child_id, crate::agent::SpawnStatus::Failed(msg.clone()));
                return msg;
            }
            Err(_) => {
                let msg = "子会话任务异常退出（内部通道关闭）".to_string();
                append_child_turn_error(&self.app, &child_id, task, &msg);
                set_spawn_status(&self.app, &child_id, crate::agent::SpawnStatus::Failed(msg.clone()));
                return msg;
            }
        };
        let final_text = o.final_text.clone();
        append_child_turn(&self.app, &child_id, task, o);
        set_spawn_status(&self.app, &child_id, crate::agent::SpawnStatus::Done(final_text.clone()));
        format!(
            "子会话已完成（标题「{}」，用户可在子任务列表中打开检视完整过程）。它的最终结果：\n\n{}",
            title, final_text
        )
    }

    /// 查询/等待子会话状态（§14.2）。等待不占并发闸——闸由子会话自身持有。
    async fn check_session(&self, args: &Json) -> String {
        let Some(id) = args
            .get("id")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        else {
            return "查询失败：缺少 id 参数（spawn_session 返回的子任务 id）".to_string();
        };
        let wait = args.get("wait").and_then(|v| v.as_bool()).unwrap_or(false);
        let timeout = args
            .get("timeout_secs")
            .and_then(|v| v.as_u64())
            .unwrap_or(120)
            .clamp(1, 600);

        let state = self.app.state::<crate::AppState>();
        let entry = state
            .spawns
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&id)
            .cloned();
        let Some(entry) = entry else {
            // 注册表只在内存：重启后从子会话产出推断状态（§14.1）
            let convs = state.conversations.lock().unwrap_or_else(|e| e.into_inner());
            let Some(c) = convs.iter().find(|x| x.id == id) else {
                return format!("没有 id 为 {} 的子任务。", id);
            };
            if c.parent_id.is_none() {
                return format!("{} 不是子任务会话。", id);
            }
            return match c.turns.last().and_then(|t| t.outs.last()) {
                Some(o) if o.kind == "error" => format!(
                    "子任务「{}」已失败（历史记录）：{}",
                    c.title,
                    o.error.clone().unwrap_or_default()
                ),
                Some(_) => format!("子任务「{}」已完成（历史记录，打开子任务列表可看全文）。", c.title),
                None => format!("子任务「{}」无任何记录。", c.title),
            };
        };

        // 先订阅再查状态，防错过唤醒（Notify 标准用法）
        loop {
            let notified = entry.done.notified();
            let cur = entry.status.lock().unwrap_or_else(|e| e.into_inner()).clone();
            match cur {
                crate::agent::SpawnStatus::Running => {
                    if !wait {
                        return format!(
                            "子任务「{}」仍在运行。传 wait=true 可等待完成，或先做其它事再查。",
                            entry.title
                        );
                    }
                    if tokio::time::timeout(std::time::Duration::from_secs(timeout), notified)
                        .await
                        .is_err()
                    {
                        return format!(
                            "等待 {} 秒后「{}」仍在运行（可再查、调大 timeout_secs，或先继续别的）。",
                            timeout, entry.title
                        );
                    }
                }
                crate::agent::SpawnStatus::Done(text) => {
                    return format!(
                        "子任务「{}」已完成。结果：\n\n{}",
                        entry.title, text
                    );
                }
                crate::agent::SpawnStatus::Failed(e) => {
                    return format!("子任务「{}」失败：{}。可换做法重派或自己完成。", entry.title, e);
                }
                crate::agent::SpawnStatus::Stopped => {
                    return format!(
                        "子任务「{}」已被主动停止。如需继续可重新委派或用 message_to_session 续话。",
                        entry.title
                    );
                }
            }
        }
    }

    /// 给已有子会话追加一条指令再跑一轮（§14.3，多轮协作）。
    /// 只允许操作**本会话的直接子会话**——防跨会话打扰（对齐 libr 谱系权限）。
    async fn message_to_session(&self, args: &Json) -> String {
        let Some(id) = args
            .get("id")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        else {
            return "发送失败：缺少 id 参数".to_string();
        };
        let Some(text) = args
            .get("text")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        else {
            return "发送失败：缺少 text 参数（要追加的指令）".to_string();
        };
        let reset = args.get("reset").and_then(|v| v.as_bool()).unwrap_or(false);

        let state = self.app.state::<crate::AppState>();
        // 校验谱系 + 取上下文 + 可选 reset
        let prior = {
            let mut convs = state.conversations.lock().unwrap_or_else(|e| e.into_inner());
            let Some(c) = convs.iter_mut().find(|x| x.id == id) else {
                return format!("发送失败：没有 id 为 {} 的会话。", id);
            };
            if c.parent_id.as_deref() != Some(self.conv_id.as_str()) {
                return "发送失败：只能给**本会话派出的子任务**续话。".to_string();
            }
            if reset {
                c.turns.clear();
                c.summary = None;
                c.summarized_upto = None;
                c.updated_at = crate::store::now_ms();
            }
            crate::chat::build_prior(c, None)
        };

        // 与 spawn 同款：chat 槽 provider
        let (model, provider_id) = {
            let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
            match cfg.chat.current() {
                Some(s) => (s.model.clone(), s.provider_id.clone()),
                None => return "发送失败：还没有配置对话模型".to_string(),
            }
        };
        let p = match crate::find_provider(&state, &provider_id) {
            Ok(p) => p,
            Err(e) => return format!("发送失败：{}", e),
        };
        if let Err(e) = crate::ensure_plugin_ready(&self.app, &state, &provider_id, &model).await {
            return format!("发送失败：{}", e);
        }

        // 重建上下文：极简 system + 子会话历史 + 新指令
        let mut messages = vec![json!({
            "role": "system",
            "content": "你是一个被委派来执行子任务的助手，这是同一任务的后续指令。结合之前的进展继续完成，直接给出结果。"
        })];
        messages.extend(prior);
        messages.push(json!({ "role": "user", "content": text }));

        // 注册 Running（覆盖旧条目）并同步执行
        let title = {
            let convs = state.conversations.lock().unwrap_or_else(|e| e.into_inner());
            convs
                .iter()
                .find(|x| x.id == id)
                .map(|c| c.title.clone())
                .unwrap_or_default()
        };
        // 每次续话发一个独立 cancel 标志（工具第二批）：stop_session 停的就是它
        let child_cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let entry = std::sync::Arc::new(crate::agent::SpawnEntry {
            status: std::sync::Mutex::new(crate::agent::SpawnStatus::Running),
            title,
            parent: self.conv_id.clone(),
            done: tokio::sync::Notify::new(),
            cancel: child_cancel.clone(),
        });
        {
            let mut reg = state.spawns.lock().unwrap_or_else(|e| e.into_inner());
            reg.insert(id.clone(), entry.clone());
        }
        crate::events::emit_child_state(&self.app, &id, "running");

        let rx = crate::agent::spawn_conversation_task(
            self.app.clone(),
            id.clone(),
            p.base_url,
            p.api_key,
            model,
            messages,
            child_cancel,
        );
        let o = match rx.await {
            Ok(Ok(o)) => o,
            Ok(Err(e)) => {
                let msg = format!("子会话续话失败：{}", e);
                append_child_turn_error(&self.app, &id, &text, &msg);
                set_spawn_status(&self.app, &id, crate::agent::SpawnStatus::Failed(msg.clone()));
                return msg;
            }
            Err(_) => {
                let msg = "子会话续话异常退出（内部通道关闭）".to_string();
                append_child_turn_error(&self.app, &id, &text, &msg);
                set_spawn_status(&self.app, &id, crate::agent::SpawnStatus::Failed(msg.clone()));
                return msg;
            }
        };
        let final_text = o.final_text.clone();
        append_child_turn(&self.app, &id, &text, o);
        set_spawn_status(&self.app, &id, crate::agent::SpawnStatus::Done(final_text.clone()));
        format!("子任务已回复。结果：\n\n{}", final_text)
    }

    /// 强制停止一个自己派出的子会话（工具第二批，对齐 libr stopSession）。
    /// 机制：置位该子会话**独立**的 cancel 标志——它会在下一个检查点
    /// （工具批边界 / 轮次边界）停下，与前台停止按钮同语义；状态标 Stopped，
    /// 后台包装任务的收尾回填经 set_spawn_status_if_running 不会覆盖它。
    async fn stop_session(&self, args: &Json) -> String {
        let Some(id) = args
            .get("id")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        else {
            return "停止失败：缺少 id 参数（spawn_session 返回的子任务 id）".to_string();
        };
        let state = self.app.state::<crate::AppState>();
        let entry = {
            let reg = state.spawns.lock().unwrap_or_else(|e| e.into_inner());
            reg.get(&id).cloned()
        };
        let Some(entry) = entry else {
            // 注册表只存内存：不在册多半是 id 写错或早已结束（历史里都查不到）
            let convs = state.conversations.lock().unwrap_or_else(|e| e.into_inner());
            return match convs.iter().find(|x| x.id == id) {
                Some(_) => format!(
                    "停止失败：{} 不在本会话派出的运行中子任务里（可能早已结束，无需停止）。",
                    id
                ),
                None => format!("停止失败：没有 id 为 {} 的子任务。", id),
            };
        };
        // 谱系守卫：只能停**本会话派出的**子任务（对齐 libr 可达性校验）
        if entry.parent != self.conv_id {
            return "停止失败：只能停止**本会话派出的**子任务。".to_string();
        }
        // 状态守卫：非 Running 是无害 no-op（对齐 libr "already finished"）
        if !matches!(
            *entry.status.lock().unwrap_or_else(|e| e.into_inner()),
            crate::agent::SpawnStatus::Running
        ) {
            let label = entry.status.lock().unwrap_or_else(|e| e.into_inner()).label();
            return format!("子任务「{}」已是 {} 状态，无需停止。", entry.title, label);
        }
        // 置独立标志 → 子会话在下一个检查点停；先标 Stopped，后台包装任务
        // 的收尾回填经 if_running 守卫不会覆盖。
        entry
            .cancel
            .store(true, std::sync::atomic::Ordering::SeqCst);
        set_spawn_status(&self.app, &id, crate::agent::SpawnStatus::Stopped);
        format!(
            "已请求停止子任务「{}」（{}）。它会在当前步骤结束后停下；用 check_session 可确认。",
            entry.title, id
        )
    }

    /// 截屏看图（工具第二批，对齐 libr captureScreen）：xcap 截屏 → PNG 落盘
    /// → 结果以 images[].path 交给视觉注入链（parse_vision_images 读这个键），
    /// 与视频帧图完全同路。区域坐标是**所选显示器截图的局部坐标**——
    /// QuickAI 没有 computerControl 消费方，不做 libr 那套虚拟桌面坐标换算。
    async fn capture_screen(&self, args: &Json) -> String {
        let display_index = args.get("display_index").and_then(|v| v.as_i64());
        if let Some(i) = display_index {
            if i < 0 {
                return json!({ "error": "display_index 必须是非负整数（0 = 主屏）。" }).to_string();
            }
        }
        // 区域：四个全给才算，缺一即报（对齐 libr 的整组校验）
        let gx = args.get("x").and_then(|v| v.as_i64());
        let gy = args.get("y").and_then(|v| v.as_i64());
        let gw = args.get("width").and_then(|v| v.as_i64());
        let gh = args.get("height").and_then(|v| v.as_i64());
        let region = match (gx, gy, gw, gh) {
            (None, None, None, None) => None,
            (Some(x), Some(y), Some(w), Some(h)) => {
                if w <= 0 || h <= 0 {
                    return json!({ "error": "width/height 必须是正整数。" }).to_string();
                }
                // u32 上限内收敛，越界由 region_within 对着真实图像尺寸报
                Some((x, y, w.min(i64::from(u32::MAX)) as u32, h.min(i64::from(u32::MAX)) as u32))
            }
            _ => {
                return json!({ "error": "区域参数不完整：x/y/width/height 必须四个同时出现，否则整屏截取。" })
                    .to_string()
            }
        };
        // vision 槽预检：没配就明说，让模型别反复截
        let vision_ok = {
            let state = self.app.state::<crate::AppState>();
            let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
            cfg.vision.current().is_some()
        };

        let dir = screenshots_dir(&self.app);
        if let Err(e) = std::fs::create_dir_all(&dir) {
            return json!({ "error": format!("创建截图目录失败：{}", e) }).to_string();
        }
        let dir_in_task = dir.clone();
        let r = tokio::task::spawn_blocking(move || -> Result<(std::path::PathBuf, u32, u32, usize), String> {
            let dir = dir_in_task;
            let monitors = xcap::Monitor::all()
                .map_err(|e| format!("枚举显示器失败：{}", e))?;
            if monitors.is_empty() {
                return Err("系统没有可用的显示器。".to_string());
            }
            let idx = display_index.unwrap_or(0) as usize;
            let monitor = monitors.get(idx).ok_or_else(|| {
                format!(
                    "display_index {} 越界，可用范围 0~{}。",
                    idx,
                    monitors.len().saturating_sub(1)
                )
            })?;
            let mut full = monitor
                .capture_image()
                .map_err(|e| format!("截屏失败：{}", e))?;
            let (bw, bh) = (full.width().max(1), full.height().max(1));
            let img = match region {
                Some((x, y, w, h)) => {
                    region_within(x, y, w, h, bw, bh)?;
                    image::imageops::crop(&mut full, x as u32, y as u32, w, h).to_image()
                }
                None => full,
            };
            let (w, h) = (img.width(), img.height());
            let mut png: Vec<u8> = Vec::new();
            image::DynamicImage::ImageRgba8(img)
                .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
                .map_err(|e| format!("PNG 编码失败：{}", e))?;
            if png.len() > 8 * 1024 * 1024 {
                return Err(format!(
                    "截图 {:.1}MB 超过 8MB 上限（多为超高分屏整屏截取）。请用 x/y/width/height 只截需要的区域。",
                    png.len() as f64 / (1024.0 * 1024.0)
                ));
            }
            // 文件名：本地时间 + 纳秒尾，避免同秒覆盖
            let name = format!(
                "shot_%Y%m%d_%H%M%S_{}.png",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.subsec_nanos())
                    .unwrap_or(0)
            );
            let path = dir.join(chrono::Local::now().format(&name).to_string());
            std::fs::write(&path, &png).map_err(|e| format!("写入截图失败：{}", e))?;
            Ok((path, w, h, png.len()))
        })
        .await
        .unwrap_or_else(|e| Err(format!("截屏线程异常：{}", e)));

        // 每次截屏顺手清 3 天前的旧图（设计 §5.2：防无限堆积）
        prune_old_screenshots(&dir);

        match r {
            Ok((path, w, h, bytes)) => {
                let mut out = json!({
                    "ok": true,
                    "path": path.to_string_lossy(),
                    "width": w,
                    "height": h,
                    "bytes": bytes,
                    "images": [{ "path": path.to_string_lossy() }],
                });
                if !vision_ok {
                    out["note"] = json!(
                        "当前未配置视觉模型（设置 → 视觉槽），截图已保存但你无法查看它的内容；\
                         请告知用户配置后再试，或改用文本方式询问屏幕内容。"
                    );
                }
                out.to_string()
            }
            Err(e) => json!({ "error": e }).to_string(),
        }
    }

    /// 交互卡片（工具第二批，对齐 libr presentInteractive 的 markdown 子集，D2）：
    /// 渲染 Markdown + 可选 text/select/multiselect 交互，**阻塞**等用户答复。
    /// 机制：present_id → oneshot sender 进 AppState.presents；前端卡片凭 start
    /// 步骤参数里的 present_id 调 resolve_interactive 回话。三路竞速：答复 /
    /// 超时（工具运行参数，默认 300s）/ 用户停止本轮。HTML 模式不做（D2：
    /// 聊天流本来就在渲染模型 markdown，不新增渲染面）；quiet 子会话禁用（D3）。
    async fn present_interactive(&self, args: &Json) -> String {
        // 静默子会话（含幻觉调用兜底——spec 已裁，正常到不了这里）
        if self.quiet {
            return "子会话不支持交互卡片（没有人会回答）。直接给出你的结果或结论。".to_string();
        }
        let content = args
            .get("content")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if content.is_empty() {
            return "调用失败：缺少 content 参数（卡片正文，Markdown）。".to_string();
        }
        // title 不在后端使用——前端卡片直接读 start 步骤参数里的 content/title/interaction；
        // 这里只做**校验**（坏参数当场打回，比渲染出残卡再报错体感好）
        match args.get("interaction") {
            None | Some(Json::Null) => {}
            Some(v) => {
                let t = v.get("type").and_then(|x| x.as_str()).unwrap_or("");
                if !matches!(t, "text" | "select" | "multiselect") {
                    return "调用失败：interaction.type 只支持 text / select / multiselect。"
                        .to_string();
                }
                let p = v
                    .get("prompt")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if p.is_empty() {
                    return "调用失败：interaction.prompt 不能为空——把要问的问题写清楚。".to_string();
                }
                let opts: Vec<String> = v
                    .get("options")
                    .and_then(|x| x.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|o| o.as_str().map(|s| s.to_string()))
                            .collect()
                    })
                    .unwrap_or_default();
                if (t == "select" || t == "multiselect") && !(2..=10).contains(&opts.len()) {
                    return format!(
                        "调用失败：{} 需要 2-10 个 options（现在 {} 个）。",
                        t,
                        opts.len()
                    );
                }
                if t == "text" && !opts.is_empty() {
                    return "调用失败：text 类型不需要 options。".to_string();
                }
            }
        };

        // present_id 必须由 agent.rs 注入（与 start 步骤展示参数同源），
        // 前端卡片凭它回话。缺失说明走了非标准路径，拒绝盲等。
        let present_id = args
            .get("present_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if present_id.is_empty() {
            return "调用失败：内部错误（present_id 缺失），请改用文本直接提问。".to_string();
        }

        // 超时走工具运行参数（设置页可调），等人比等插件久，默认 300s
        let timeout_secs = {
            let state = self.app.state::<crate::AppState>();
            let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
            cfg.tool_limits(&crate::config::tool_key("builtin", "present_interactive"))
                .timeout
                .unwrap_or(300)
        }
        .clamp(10, 3600);

        let (tx, rx) = tokio::sync::oneshot::channel::<Option<String>>();
        {
            let state = self.app.state::<crate::AppState>();
            state
                .presents
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(present_id.clone(), tx);
        }
        // 三路竞速：答复 / 超时 / 用户停止本轮（不能死等，停止必须立刻生效）
        let mut outcome = "timeout";
        let mut answer: Option<String> = None;
        tokio::select! {
            r = rx => {
                match r {
                    Ok(Some(a)) => { answer = Some(a); outcome = "answered"; }
                    Ok(None) => outcome = "cancelled",
                    Err(_) => outcome = "cancelled",
                }
            }
            _ = tokio::time::sleep(std::time::Duration::from_secs(timeout_secs)) => {}
            _ = wait_cancel_flag(self.cancel.clone()) => outcome = "stopped",
        }
        // 一次性销毁：超时/停止后残留的 sender 丢弃，迟到的 resolve 得到「已失效」
        {
            let state = self.app.state::<crate::AppState>();
            state
                .presents
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&present_id);
        }
        match outcome {
            "answered" => format!("用户答复：{}", answer.unwrap_or_default()),
            "cancelled" => "用户取消了回答。不要假设答案；基于已有信息继续，或稍后用文本直接询问。".to_string(),
            "stopped" => "用户停止了本轮，回答未给出。".to_string(),
            _ => format!(
                "等待 {} 秒超时，用户没有回答（可能暂时离开）。基于已有信息继续，或稍后用文本直接询问。",
                timeout_secs
            ),
        }
    }


    /// 把子会话的这一轮（任务 + 分轮叙述 + 过程步骤 + 产出）写进子会话并落库。


    /// 创建（整体替换）当前会话的执行计划。落库 + 发 `plan://update` 让前端计划卡实时刷新。
    fn create_plan(&self, args: &Json) -> String {
        let goal = args.get("goal").and_then(|v| v.as_str()).unwrap_or("").trim();
        if goal.is_empty() {
            return "创建计划失败：缺少 goal 参数——用一句话说明这次任务的总目标".to_string();
        }
        let todos: Vec<String> = args
            .get("todos")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect())
            .unwrap_or_default();
        let clipped = todos.len() > crate::store::PLAN_MAX_TODOS;
        let plan = crate::store::Plan::new(goal, &todos);

        let state = self.app.state::<crate::AppState>();
        let mut guard = state.conversations.lock().unwrap_or_else(|e| e.into_inner());
        let Some(c) = guard.iter_mut().find(|x| x.id == self.conv_id) else {
            return "创建计划失败：找不到当前会话".to_string();
        };
        c.plan = Some(plan.clone());
        c.updated_at = crate::store::now_ms();
        let snapshot = guard.clone();
        drop(guard);
        let _ = crate::store::save_all(&self.app, &snapshot);
        crate::events::emit_plan_update(&self.app, &self.conv_id, Some(&plan));
        format!(
            "计划已创建并展示给用户{}。后续每完成一步用 update_todo 更新状态。\n{}",
            if clipped {
                format!("（待办超过 {} 条，多余部分已截断）", crate::store::PLAN_MAX_TODOS)
            } else {
                String::new()
            },
            plan.to_prompt_block()
        )
    }

    /// 更新计划里一条待办的状态 / 文字。
    ///
    /// 错误一律**回喂真实状态**（项目纪律：提示与真实错误一致，模型才能自纠）：
    /// id 不存在时把当前整份计划带回去，而不是干巴巴一句「没找到」。
    fn update_todo(&self, args: &Json) -> String {
        let Some(id) = args.get("id").and_then(|v| v.as_u64()) else {
            return "更新失败：缺少 id 参数（就是计划列表里每条前的序号）".to_string();
        };
        let status = args
            .get("status")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let text = args
            .get("text")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        // 全部校验放在动手之前，避免改到一半才发现参数坏
        if status.is_none() && text.is_none() {
            return "更新失败：至少要给 status 或 text 之一（id 只负责定位）".to_string();
        }
        if let Some(s) = &status {
            if !matches!(s.as_str(), "pending" | "in_progress" | "done" | "cancelled") {
                return format!(
                    "更新失败：status 只能是 pending / in_progress / done / cancelled，收到的是「{}」",
                    s
                );
            }
        }

        let state = self.app.state::<crate::AppState>();
        let mut guard = state.conversations.lock().unwrap_or_else(|e| e.into_inner());
        // 先在不可变借用下「定位 + 带真实状态的报错」，再切可变借用改值
        let found = guard
            .iter()
            .find(|x| x.id == self.conv_id)
            .and_then(|c| c.plan.as_ref());
        match found {
            None => return "更新失败：当前会话还没有计划。先用 create_plan 创建一份".to_string(),
            Some(p) if !p.todos.iter().any(|t| u64::from(t.id) == id) => {
                return format!(
                    "更新失败：计划里没有编号 {} 的待办。当前计划：\n{}",
                    id,
                    p.to_prompt_block()
                );
            }
            _ => {}
        }
        let mut updated: Option<crate::store::Plan> = None;
        if let Some(c) = guard.iter_mut().find(|x| x.id == self.conv_id) {
            let now = crate::store::now_ms();
            let mut ok = false;
            if let Some(plan) = c.plan.as_mut() {
                if let Some(todo) = plan.todos.iter_mut().find(|t| u64::from(t.id) == id) {
                    if let Some(t) = text {
                        todo.text = t.chars().take(crate::store::PLAN_TODO_MAX_CHARS).collect();
                    }
                    if let Some(s) = status {
                        todo.status = s;
                    }
                    plan.updated_at = now;
                    updated = Some(plan.clone());
                    ok = true;
                }
            }
            if ok {
                c.updated_at = now;
            }
        }
        let Some(plan) = updated else {
            return "更新失败：没改成功（会话或待办在执行间隙消失了）".to_string();
        };
        let snapshot = guard.clone();
        drop(guard);
        let _ = crate::store::save_all(&self.app, &snapshot);
        crate::events::emit_plan_update(&self.app, &self.conv_id, Some(&plan));
        format!("已更新。当前计划：\n{}", plan.to_prompt_block())
    }
}



// ---------------------------------------------------------------- 常驻记忆（阶段 3，§12.2）
// 受 agent.memory 门控（与检索三通道同一开关）：关闭时 run_conversation 在收集段
// 就把这三个工具裁掉，模型根本看不到。隐私默认关（阶段 0 边界）。

impl BuiltinCtx {
    /// 写一条长期记忆。精确重复不插入，回喂已存在的编号（§12.2 查重纪律）。
    fn remember(&self, args: &Json) -> String {
        let fact = args.get("fact").and_then(|v| v.as_str()).unwrap_or("").trim();
        if fact.is_empty() {
            return "写入失败：缺少 fact 参数——一条完整、自包含的事实陈述".to_string();
        }
        if fact.chars().count() > 500 {
            return "写入失败：fact 超过 500 字。请拆成多条更小的独立事实".to_string();
        }
        match crate::db::memory_insert(fact, &self.conv_id) {
            Ok((id, true)) => format!(
                "已记入长期记忆（#{}）。新对话也会自动知道这条；用户可在设置里查看或删除。",
                id
            ),
            Ok((id, false)) => format!(
                "这条已经记过了（#{}，内容完全相同），没有重复写入。无需再记。",
                id
            ),
            Err(e) => format!("写入失败：{}", e),
        }
    }

    /// 查看长期记忆：带词 LIKE 过滤（AND），不带按更新时间倒序。命中刷新 accessed_at。
    fn list_memories(&self, args: &Json) -> String {
        let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("").trim();
        let limit = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .unwrap_or(5)
            .clamp(1, 20) as usize;
        match crate::db::memory_search(query, limit) {
            Ok(rows) if rows.is_empty() => {
                if query.is_empty() {
                    "长期记忆目前是空的。用户聊到值得长期记住的偏好/事实时，用 remember 记下来。".to_string()
                } else {
                    format!("没有包含「{}」的长期记忆。", query)
                }
            }
            Ok(rows) => {
                let lines: Vec<String> = rows
                    .iter()
                    .map(|m| format!("#{} {}", m.id, m.fact))
                    .collect();
                format!("长期记忆（{} 条）：\n{}", rows.len(), lines.join("\n"))
            }
            Err(e) => format!("读取失败：{}", e),
        }
    }

    /// 删除一条长期记忆。回喂被删内容摘要，防误删无感（§12.2）。
    fn forget(&self, args: &Json) -> String {
        let Some(id) = args.get("id").and_then(|v| v.as_i64()) else {
            return "删除失败：缺少 id 参数（list_memories 返回的 # 编号）".to_string();
        };
        match crate::db::memory_delete(id) {
            Ok(Some(fact)) => {
                let brief: String = fact.chars().take(40).collect();
                format!("已删除记忆 #{}（内容：{}…）。", id, brief)
            }
            Ok(None) => format!("没有 #{} 这条记忆。可用 list_memories 查看现有编号。", id),
            Err(e) => format!("删除失败：{}", e),
        }
    }
}

// ---------------------------------------------------------------- 子会话产出落库（自由函数，P2b）

pub(crate) fn append_child_turn(
    app: &AppHandle,
    child_id: &str,
    task: &str,
    o: crate::agent::RunOutcome,
) {
    let state = app.state::<crate::AppState>();
    {
        let mut convs = state.conversations.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = convs.iter_mut().find(|x| x.id == child_id) {
            let mut outs: Vec<crate::store::Out> = o
                .rounds
                .into_iter()
                .map(|n| crate::store::Out {
                    kind: "text".to_string(),
                    text: Some(n.text),
                    media: None,
                    usage: None,
                    error: None,
                    round: Some(n.round),
                    thinking: n.thinking,
                })
                .collect();
            outs.push(crate::store::Out {
                kind: "text".to_string(),
                text: Some(o.final_text),
                media: None,
                usage: None,
                error: None,
                round: Some(outs.len() as u32 + 1),
                thinking: if o.final_thinking.trim().is_empty() {
                    None
                } else {
                    Some(o.final_thinking)
                },
            });
            c.turns.push(crate::store::Turn {
                id: crate::store::new_id("t"),
                created_at: crate::store::now_ms(),
                mode: "chat".to_string(),
                user: crate::store::TurnUser { text: task.to_string(), ..Default::default() },
                process: crate::store::Process { steps: o.steps, total_ms: 0 },
                outs,
            });
            c.updated_at = crate::store::now_ms();
        }
    }
    let snapshot = state.conversations.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let _ = crate::store::save_all(app, &snapshot);
}

pub(crate) fn append_child_turn_error(app: &AppHandle, child_id: &str, task: &str, msg: &str) {
    let state = app.state::<crate::AppState>();
    {
        let mut convs = state.conversations.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = convs.iter_mut().find(|x| x.id == child_id) {
            c.turns.push(crate::store::Turn {
                id: crate::store::new_id("t"),
                created_at: crate::store::now_ms(),
                mode: "chat".to_string(),
                user: crate::store::TurnUser { text: task.to_string(), ..Default::default() },
                process: crate::store::Process::default(),
                outs: vec![crate::store::Out {
                    kind: "error".to_string(),
                    text: None,
                    media: None,
                    usage: None,
                    error: Some(msg.to_string()),
                    round: None,
                    thinking: None,
                }],
            });
            c.updated_at = crate::store::now_ms();
        }
    }
    let snapshot = state.conversations.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let _ = crate::store::save_all(app, &snapshot);
}

/// 更新注册表状态并广播（§14.1）：唤醒所有 check_session 等待者 + child://state 事件。
fn set_spawn_status(app: &AppHandle, child_id: &str, status: crate::agent::SpawnStatus) {
    let label = status.label();
    let state = app.state::<crate::AppState>();
    let reg = state.spawns.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(e) = reg.get(child_id) {
        *e.status.lock().unwrap_or_else(|e2| e2.into_inner()) = status;
        e.done.notify_waiters();
    }
    drop(reg);
    crate::events::emit_child_state(app, child_id, label);
}

/// 同 set_spawn_status，但**只在仍是 Running 时写入**（工具第二批）：
/// stop_session 已把条目标成 Stopped 后，后台包装任务的收尾回填不得覆盖。
/// 条目不在注册表（无登记的旧路径）时保持沉默，与 set_spawn_status 同语义。
fn set_spawn_status_if_running(
    app: &AppHandle,
    child_id: &str,
    status: crate::agent::SpawnStatus,
) {
    let state = app.state::<crate::AppState>();
    let reg = state.spawns.lock().unwrap_or_else(|e| e.into_inner());
    let Some(e) = reg.get(child_id) else {
        return;
    };
    {
        let mut st = e.status.lock().unwrap_or_else(|e2| e2.into_inner());
        if !matches!(*st, crate::agent::SpawnStatus::Running) {
            return;
        }
        *st = status;
        e.done.notify_waiters();
    }
    drop(reg);
    crate::events::emit_child_state(app, child_id, status_label_of(&state, child_id));
}

/// 读注册表里条目的当前标签（set_spawn_status_if_running 用：label() 消费
/// status，写入后拿不到，只能回读）。
fn status_label_of(state: &tauri::State<'_, crate::AppState>, child_id: &str) -> &'static str {
    let reg = state.spawns.lock().unwrap_or_else(|e| e.into_inner());
    reg.get(child_id)
        .and_then(|e| e.status.lock().ok())
        .map(|s| s.label())
        .unwrap_or("running")
}

// ---------------------------------------------------------------- 截屏看图（工具第二批，capture_screen）

/// 截图统一保存目录：capture_screen 的产出位置，也是视觉注入对内置工具的
/// 白名单前缀（inject_vision_frames 里 pid 为空时用它，见 agent.rs）。
pub(crate) fn screenshots_dir(app: &AppHandle) -> std::path::PathBuf {
    let state = app.state::<crate::AppState>();
    let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
    crate::db::data_dir(app, &cfg).join("screenshots")
}

/// 区域校验（纯函数，可测）：区域必须完整落在图像边界内。
/// x/y 是所选显示器截图的**局部坐标**（0,0 = 左上角）。
fn region_within(x: i64, y: i64, w: u32, h: u32, bw: u32, bh: u32) -> Result<(), String> {
    if x < 0 || y < 0 {
        return Err(format!(
            "区域坐标 x={}, y={} 不能为负。x/y 是所选显示器截图的局部坐标（0,0 = 左上角）。",
            x, y
        ));
    }
    if x + i64::from(w) > i64::from(bw) || y + i64::from(h) > i64::from(bh) {
        return Err(format!(
            "区域 ({}, {}, {}x{}) 超出截图边界 {}x{}。请缩小区域或整屏截取。",
            x, y, w, h, bw, bh
        ));
    }
    Ok(())
}

/// 清理超过 3 天的旧截图（设计 §5.2）：每次截屏顺手做，防目录无限堆积。
fn prune_old_screenshots(dir: &std::path::Path) {
    let cutoff = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
        .saturating_sub(3 * 24 * 3600);
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let older = e
                .metadata()
                .ok()
                .and_then(|md| md.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() < cutoff)
                .unwrap_or(false);
            if older {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

/// 轮询取消标志直到置位（present_interactive 的 select 分支用）：
/// 标志是普通 AtomicBool 不是异步源，只能轮询；400ms 粒度对「点停止」体感足够。
async fn wait_cancel_flag(cancel: std::sync::Arc<std::sync::atomic::AtomicBool>) {
    use std::sync::atomic::Ordering;
    loop {
        if cancel.load(Ordering::SeqCst) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    }
}

// ---------------------------------------------------------------- 会话便签（§17，搬运 libr scratchpad）
// 存储：<data_dir>/scratchpad/<conv_id>.json（会话隔离，跨轮保留）。

const SCRATCH_MAX_NOTES: usize = 10;
const SCRATCH_MAX_CHARS: usize = 2000;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct ScratchNote {
    pub(crate) id: u32,
    pub(crate) title: String,
    pub(crate) content: String,
    pub(crate) created_at: i64,
}

pub(crate) fn scratch_path(app: &AppHandle, conv_id: &str) -> Result<std::path::PathBuf, String> {
    let state = app.state::<crate::AppState>();
    let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
    let dir = crate::db::data_dir(app, &cfg).join("scratchpad");
    Ok(dir.join(format!("{}.json", conv_id)))
}

pub(crate) fn scratch_load(path: &std::path::Path) -> Vec<ScratchNote> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn scratch_save(path: &std::path::Path, notes: &[ScratchNote]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建便签目录失败：{}", e))?;
    }
    let body = serde_json::to_string_pretty(notes).map_err(|e| e.to_string())?;
    std::fs::write(path, body).map_err(|e| format!("写便签失败：{}", e))
}

impl BuiltinCtx {
    /// 写便签：带 id 更新，不带新增（满 10 条拒绝新增，提示先清理——libr 同纪律）。
    fn scratch_write(&self, args: &Json) -> String {
        let content = args.get("content").and_then(|v| v.as_str()).unwrap_or("").trim();
        if content.is_empty() {
            return "写入失败：缺少 content 参数".to_string();
        }
        let title = args
            .get("title")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| content.chars().take(20).collect());
        let content: String = content.chars().take(SCRATCH_MAX_CHARS).collect();
        let path = match scratch_path(&self.app, &self.conv_id) {
            Ok(p) => p,
            Err(e) => return format!("写入失败：{}", e),
        };
        let mut notes = scratch_load(&path);
        if let Some(id) = args.get("id").and_then(|v| v.as_u64()).map(|v| v as u32) {
            match notes.iter_mut().find(|n| n.id == id) {
                Some(n) => {
                    n.title = title;
                    n.content = content;
                }
                None => {
                    return format!(
                        "写入失败：没有 #{} 这条便签。用 scratch_list 查看现有编号。",
                        id
                    )
                }
            }
            if let Err(e) = scratch_save(&path, &notes) {
                return format!("写入失败：{}", e);
            }
            return format!("便签 #{} 已更新。", id);
        }
        if notes.len() >= SCRATCH_MAX_NOTES {
            return format!(
                "写入失败：便签已满（{} 条）。请先用 scratch_clear 删除不再需要的条目，\
                 或用 id 更新既有便签。",
                SCRATCH_MAX_NOTES
            );
        }
        let id = notes.iter().map(|n| n.id).max().unwrap_or(0) + 1;
        notes.push(ScratchNote {
            id,
            title,
            content,
            created_at: crate::store::now_ms(),
        });
        if let Err(e) = scratch_save(&path, &notes) {
            return format!("写入失败：{}", e);
        }
        format!("已记录便签 #{}。scratch_list 可查看全部。", id)
    }

    fn scratch_list(&self) -> String {
        let path = match scratch_path(&self.app, &self.conv_id) {
            Ok(p) => p,
            Err(e) => return format!("读取失败：{}", e),
        };
        let notes = scratch_load(&path);
        if notes.is_empty() {
            return "工作便签为空。长任务中用 scratch_write 记录中间发现。".to_string();
        }
        let lines: Vec<String> = notes
            .iter()
            .map(|n| {
                if n.title.is_empty() {
                    format!("#{} {}", n.id, n.content)
                } else {
                    format!("#{} [{}] {}", n.id, n.title, n.content)
                }
            })
            .collect();
        format!("工作便签（{} 条）：\n{}", notes.len(), lines.join("\n"))
    }

    fn scratch_clear(&self, args: &Json) -> String {
        let path = match scratch_path(&self.app, &self.conv_id) {
            Ok(p) => p,
            Err(e) => return format!("删除失败：{}", e),
        };
        let mut notes = scratch_load(&path);
        let removed;
        match args.get("id").and_then(|v| v.as_u64()).map(|v| v as u32) {
            Some(id) => {
                let before = notes.len();
                notes.retain(|n| n.id != id);
                removed = before - notes.len();
                if removed == 0 {
                    return format!("没有 #{} 这条便签。用 scratch_list 查看现有编号。", id);
                }
            }
            None => {
                removed = notes.len();
                notes.clear();
            }
        }
        if let Err(e) = scratch_save(&path, &notes) {
            return format!("删除失败：{}", e);
        }
        format!("已删除 {} 条便签。", removed)
    }

    fn think_tool(&self, args: &Json) -> String {
        let thought = args.get("thought").and_then(|v| v.as_str()).unwrap_or("").trim();
        if thought.is_empty() {
            return "（思考内容为空——把你要想的东西写进 thought 参数）".to_string();
        }
        "（思考已记录。基于它决定下一步：需要事实就调用工具，需要记住就写便签，想清楚了就直接行动。）".to_string()
    }

    /// 命令执行（§17，搬运 libr workspace 的 shell 族 v1）：一次性 cmd /C。
    /// 护栏：cwd 锁工作空间内（resolve_within）、超时杀进程、输出走调用方的
    /// truncate/spillover、强制审批（default_requires_approval）。
    async fn run_command_tool(&self, args: &Json) -> String {
        let command = args
            .get("command")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if command.is_empty() {
            return "执行失败：缺少 command 参数".to_string();
        }
        let timeout = args
            .get("timeout_secs")
            .and_then(|v| v.as_u64())
            .unwrap_or(60)
            .clamp(5, 300);
        let Some(root) = crate::file_io::workspace_root(self) else {
            return "执行失败：命令执行需要先设置工作空间（设置 → 工作空间）。".to_string();
        };
        let cwd_path = match args
            .get("cwd")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        {
            Some(rel) => match crate::file_io::resolve_within(&root, &rel) {
                Ok(p) => p,
                Err(e) => return format!("执行失败：{}", e),
            },
            None => root,
        };

        let mut cmd = tokio::process::Command::new("cmd");
        cmd.args(["/C", &format!("chcp 65001>NUL & {}", command)]) // 强制 UTF-8 输出（中文 Windows GBK 问题）
            .current_dir(&cwd_path)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW：不弹控制台窗口

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => return format!("启动失败：{}", e),
        };
        let mut so_pipe = child.stdout.take().expect("stdout piped");
        let mut se_pipe = child.stderr.take().expect("stderr piped");
        async fn drain<R: tokio::io::AsyncReadExt + Unpin>(r: &mut R) -> String {
            let mut buf = Vec::new();
            let _ = r.read_to_end(&mut buf).await;
            String::from_utf8_lossy(&buf).into_owned()
        }
        let run = async {
            let status = child.wait().await;
            let so = drain(&mut so_pipe).await;
            let se = drain(&mut se_pipe).await;
            (status, so, se)
        };
        match tokio::time::timeout(std::time::Duration::from_secs(timeout), run).await {
            Ok((Ok(status), so, se)) => {
                let code = status.code().unwrap_or(-1);
                format!("退出码：{}\n--- 输出 ---\n{}\n--- 错误 ---\n{}", code, so, se)
            }
            Ok((Err(e), _, _)) => format!("执行失败：{}", e),
            Err(_) => {
                let _ = child.kill().await;
                let _ = child.wait().await;
                format!(
                    "执行超时（{} 秒），进程已终止。可把命令拆小、用后台方式跑，或调大 timeout_secs。",
                    timeout
                )
            }
        }
    }
}

// ---------------------------------------------------------------- 知识库（§18，文档沉淀）

impl BuiltinCtx {
    /// 生成向量（embedding 槽）。槽未配置返回 Err——调用方降级为纯关键词。
    async fn embed_texts(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        let state = self.app.state::<crate::AppState>();
        let (model, provider_id) = {
            let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
            match cfg.embedding.current() {
                Some(s) => (s.model.clone(), s.provider_id.clone()),
                None => return Err("未配置 embedding 模型".to_string()),
            }
        };
        let p = crate::find_provider(&state, &provider_id)?;
        crate::ensure_plugin_ready(&self.app, &state, &provider_id, &model).await?;
        crate::provider::generate_embedding(&p.base_url, &p.api_key, &model, texts).await
    }

    async fn kb_save(&self, args: &Json) -> String {
        let title = args.get("title").and_then(|v| v.as_str()).unwrap_or("").trim();
        let content = args.get("content").and_then(|v| v.as_str()).unwrap_or("").trim();
        let source = args.get("source").and_then(|v| v.as_str()).unwrap_or("").trim();
        if title.is_empty() || content.is_empty() {
            return "入库失败：title 和 content 都不能为空".to_string();
        }
        if content.chars().count() > 4000 {
            return "入库失败：content 超过 4000 字。请按主题拆成多条分别入库。".to_string();
        }
        // 向量：embedding 槽可用就生成，失败降级为纯关键词（不阻塞入库）
        let (vec_note, embedding) = match self.embed_texts(&[content.to_string()]).await {
            Ok(v) if v.first().map(|x| !x.is_empty()).unwrap_or(false) => {
                (String::new(), Some(v[0].clone()))
            }
            Ok(_) => ("（向量生成返回空，已降级为纯关键词检索）".to_string(), None),
            Err(e) => (format!("（未生成向量：{e}；已降级为纯关键词检索）"), None),
        };
        match crate::kb::kb_insert(title, source, content, embedding.as_deref()) {
            Ok(id) => format!(
                "已入库（#{id}，语义化检索可用）。{vec_note}\n需要删除时用 kb_delete(id={id})。"
            ),
            Err(e) => format!("入库失败：{}", e),
        }
    }

    async fn kb_search(&self, args: &Json) -> String {
        let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("").trim();
        if query.is_empty() {
            return "检索失败：缺少 query 参数".to_string();
        }
        let limit = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .unwrap_or(5)
            .clamp(1, 20) as usize;
        let all = match crate::kb::kb_all_with_vectors() {
            Ok(v) => v,
            Err(e) => return format!("检索失败：{}", e),
        };
        if all.is_empty() {
            return "知识库为空。把值得沉淀的文档内容用 kb_save 分条入库。".to_string();
        }
        // 查询向量（降级：生成失败 → 纯关键词）
        let qvec = self
            .embed_texts(&[query.to_string()])
            .await
            .ok()
            .and_then(|v| v.into_iter().next());
        let qwords: Vec<String> = query
            .split_whitespace()
            .map(|w| w.to_lowercase())
            .filter(|w| !w.is_empty())
            .collect();
        // 混合评分：0.7×余弦 + 0.3×关键词命中率；无向量/维度不匹配的条目纯关键词
        let mut scored: Vec<(f32, crate::kb::KbEntry)> = all
            .into_iter()
            .filter_map(|(e, evec)| {
                let content_l = e.content.to_lowercase();
                let title_l = e.title.to_lowercase();
                let kw = if qwords.is_empty() {
                    0.0
                } else {
                    let hit = qwords
                        .iter()
                        .filter(|w| content_l.contains(w.as_str()) || title_l.contains(w.as_str()))
                        .count();
                    hit as f32 / qwords.len() as f32
                };
                let sim = match (&qvec, &evec) {
                    (Some(q), Some(v)) if q.len() == v.len() => crate::kb::cosine(q, v),
                    _ => 0.0,
                };
                // sim 实用区间 [0,1]，截断负值
                let score = 0.7 * sim.clamp(0.0, 1.0) + 0.3 * kw;
                if score <= 0.01 {
                    None
                } else {
                    Some((score, e))
                }
            })
            .collect();
        if scored.is_empty() {
            return format!("知识库里没有与「{query}」相关的内容。");
        }
        scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        scored.truncate(limit);
        crate::kb::kb_touch(&scored.iter().map(|(_, e)| e.id).collect::<Vec<_>>());
        let lines: Vec<String> = scored
            .iter()
            .map(|(score, e)| {
                let c: String = e.content.chars().take(1200).collect();
                let more = if e.content.chars().count() > 1200 { "…（已截断）" } else { "" };
                format!(
                    "#{} [{}] 相关度 {:.2}\n{}{}\n（来源：{}）",
                    e.id,
                    e.title,
                    score,
                    c,
                    more,
                    if e.source.is_empty() { "无" } else { &e.source }
                )
            })
            .collect();
        format!(
            "知识库检索「{}」命中 {} 条（按相关度）：\n{}\n\n删除用 kb_delete(id=N)。",
            query,
            scored.len(),
            lines.join("\n\n")
        )
    }

    fn kb_delete(&self, args: &Json) -> String {
        let Some(id) = args.get("id").and_then(|v| v.as_i64()) else {
            return "删除失败：缺少 id 参数（kb_search 返回的 # 序号）".to_string();
        };
        match crate::kb::kb_delete(id) {
            Ok(Some(title)) => format!("已删除知识库条目 #{}（{}）。", id, title),
            Ok(None) => format!("没有 #{} 这条知识。用 kb_search 查看现有条目。", id),
            Err(e) => format!("删除失败：{}", e),
        }
    }
}

// ---------------------------------------------------------------- 测试（工具第二批）

#[cfg(test)]
mod batch2_tests {
    use super::*;

    /// 截屏区域校验：边界内通过；越界/负坐标被拒（对齐 libr 的整组校验语义）
    #[test]
    fn region_within_bounds() {
        // 整屏内合法区域
        assert!(region_within(0, 0, 100, 50, 1920, 1080).is_ok());
        assert!(region_within(1820, 1030, 100, 50, 1920, 1080).is_ok());
        // 恰好贴边（x+w == bw）合法
        assert!(region_within(1820, 0, 100, 1080, 1920, 1080).is_ok());
        // 超出右/下边界
        assert!(region_within(1821, 0, 100, 50, 1920, 1080).is_err());
        assert!(region_within(0, 1031, 100, 50, 1920, 1080).is_err());
        // 负坐标
        assert!(region_within(-1, 0, 100, 50, 1920, 1080).is_err());
        assert!(region_within(0, -1, 100, 50, 1920, 1080).is_err());
        // 零尺寸合法（空区域由调用方参数校验拦，这里只管边界）
        assert!(region_within(0, 0, 0, 0, 1920, 1080).is_ok());
    }

    /// 工具第二批登记检查：stop_session / capture_screen 都是内置工具、
    /// capture_screen 默认要审批（D4 隐私），stop_session / present_interactive 不用。
    #[test]
    fn batch2_builtin_registration() {
        for n in ["stop_session", "capture_screen"] {
            assert!(has_builtin(n), "{} 应是内置工具", n);
        }
        assert!(
            crate::agent::default_requires_approval("capture_screen"),
            "截屏默认要审批（隐私敏感，D4）"
        );
        assert!(!crate::agent::default_requires_approval("stop_session"));
        assert!(!crate::agent::default_requires_approval("present_interactive"));
        // capture_screen 声明了视觉输出（注入链复用）
        let spec = builtin_tool_specs()
            .into_iter()
            .find(|s| s.name == "capture_screen")
            .expect("capture_screen spec 应存在");
        assert!(spec.vision_output, "capture_screen 必须声明 vision_output");
        // stop_session 反之不声明
        let stop = builtin_tool_specs()
            .into_iter()
            .find(|s| s.name == "stop_session")
            .expect("stop_session spec 应存在");
        assert!(!stop.vision_output);
    }
}

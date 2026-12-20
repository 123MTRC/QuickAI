use crate::config::log_line;
use crate::db;
use crate::persist;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use tauri::{AppHandle, Manager};

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

static SEQ: AtomicU64 = AtomicU64::new(0);

/// 生成稳定唯一 id（同一毫秒内多次创建也不会撞）
pub fn new_id(prefix: &str) -> String {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{}_{}_{}", prefix, now_ms(), n)
}

// ---------------------------------------------------------------------------
// 旧模型（扁平 messages）：仅用于读取历史存档文件并迁移，业务代码不再使用
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LegacyMessage {
    pub role: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub images: Option<Vec<String>>,
    #[serde(default)]
    pub media: Option<serde_json::Value>,
    #[serde(default)]
    pub steps: Option<String>,
    #[serde(default)]
    pub meta: Option<String>,
}

// ---------------------------------------------------------------------------
// 新模型：一轮对话 = 一个「体块」Turn，固定三层
//   第 1 层 user     —— 用户输入（各模式一致）
//   第 2 层 process  —— 过程（各模式一致；无工具调用时 steps 为空，不渲染但保留记录）
//   第 3 层 outs     —— 输出结果数组（文本 / 图片 / 视频 / 错误），整体必然排在 process 之后
// 顺序由结构保证，不再依赖「写入时机」，因此不可能出现输出跑到输入之前的情况。
// ---------------------------------------------------------------------------

/// 过程步骤：Agent 工具调用与手动生成链路统一为同一结构，
/// 用 source 显式区分来源，不再靠字段名猜测（旧 isGenStep 的来源）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Step {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    /// "agent"（模型自主调用工具）| "manual"（手动生图/生视频链路）
    #[serde(default)]
    pub source: String,
    /// start | done | error
    ///
    /// 曾用 `uploaded` 阶段表达"图床上传完成"——那是图床还埋在生图/生视频链路内部的时代。
    /// 图床已工具化为内置工具 `upload_image`（自带 start/done/error），故该阶段已废弃：
    /// **有没有用图床 = 过程里有没有 `upload_image` 这一步**，不再靠任何标志推断。
    #[serde(default)]
    pub phase: String,
    #[serde(default)]
    pub ms: Option<u64>,
    /// 入参（已脱敏，图片只存摘要）：prompt / size / params / images / urls 等
    #[serde(default)]
    pub args: Option<serde_json::Value>,
    #[serde(default)]
    pub result: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    /// 分轮消息流（§13.2）：这次调用属于 agent 循环的第几轮（1 起）。
    /// None = 旧数据 / 非分轮链路（手动生图等）——渲染时走原有整块折叠区。
    #[serde(default)]
    pub round: Option<u32>,
}

/// 第 3 层的一项产出。kind 决定渲染方式：
/// text（正文，可带 usage）、image / video（媒体）、error（失败原因）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Out {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub media: Option<serde_json::Value>,
    /// { elapsedMs, promptTokens, completionTokens, totalTokens }
    #[serde(default)]
    pub usage: Option<serde_json::Value>,
    #[serde(default)]
    pub error: Option<String>,
    /// 分轮消息流（§13.2）：这条产出属于 agent 循环的第几轮（1 起）。
    /// None = 旧数据 / 非分轮产出（手动生图、错误等）。
    #[serde(default)]
    pub round: Option<u32>,
    /// 该轮的思考内容（reasoning_content，provider 捕获后随产出落库）。默认折叠显示。
    #[serde(default)]
    pub thinking: Option<String>,
}

/// 第 2 层：过程。恒存在（无工具调用时 steps 为空数组），导出/统计可据此判断"这轮没调工具"。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Process {
    #[serde(default)]
    pub steps: Vec<Step>,
    #[serde(default)]
    pub total_ms: u64,
}

/// 用户消息附带的**非图片**附件元信息（输入框文件支持优化：对话流里显示文件用）。
/// 只存元数据与落盘路径，不存内容——文本内容已注入提示词，file 已落盘工作空间
/// files/；视频缩略图是几十 KB 级 dataURL，与 images 存全图的先例同量级。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TurnAttachment {
    /// text | file（视频也是 file，带 thumb）
    pub kind: String,
    pub name: String,
    #[serde(default)]
    pub size: Option<u64>,
    /// file 类：落盘绝对路径（回看时可直接打开）
    #[serde(default)]
    pub path: Option<String>,
    /// 相对工作空间路径（files/xxx，显示用；未激活工作空间回退 data_dir 时为 None）
    #[serde(default)]
    pub path_rel: Option<String>,
    /// 视频抽帧缩略图 dataURL
    #[serde(default)]
    pub thumb: Option<String>,
    /// 文本类：内容超 256KB 被截断
    #[serde(default)]
    pub truncated: bool,
}

/// 第 1 层：用户输入
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TurnUser {
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub images: Option<Vec<String>>,
    /// chat | image | video（触发时的模式，便于回看与重新生成）
    #[serde(default)]
    pub mode: String,
    /// 手动模式下的入参快照（尺寸/比例/首末帧等）
    #[serde(default)]
    pub params: Option<serde_json::Value>,
    /// 非图片附件（文本引用 / 落盘文件 / 视频），旧数据无此字段
    #[serde(default)]
    pub attachments: Option<Vec<TurnAttachment>>,
    /// chat 模式**实际发给模型**的文本（技能展开 / 引用与附件路径注入后）。
    /// 记录里的 `text` 保留用户原文（如 `/技能 触发词`），重放（regenerate）必须用
    /// 这份——否则技能轮重放的是触发词字面量、纯附件轮是空串，模型会答非所问
    /// （真机反馈：重新生成答的是之前的问题）。空/缺省时回退 text（旧数据兼容）。
    #[serde(default)]
    pub sent_text: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Turn {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub created_at: i64,
    /// chat | image | video
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub user: TurnUser,
    #[serde(default)]
    pub process: Process,
    #[serde(default)]
    pub outs: Vec<Out>,
}

impl Default for TurnUser {
    fn default() -> Self {
        Self {
            text: String::new(),
            images: None,
            mode: "chat".to_string(),
            params: None,
            attachments: None,
            sent_text: None,
        }
    }
}

// ---------------------------------------------------------------------------
// 计划（P1 计划工具组，方案见 docs/Agent框架升级方案_对标libr-agent.md §八）
// ---------------------------------------------------------------------------

/// 计划规模上限：防模型把计划区刷成第二上下文（每轮都会注入 system）。
pub const PLAN_MAX_TODOS: usize = 20;
/// 单条待办的文字上限（字符）。
pub const PLAN_TODO_MAX_CHARS: usize = 300;
/// 总目标的文字上限（字符）。
pub const PLAN_GOAL_MAX_CHARS: usize = 500;

/// 一条计划待办。
///
/// `status` 用字符串而非枚举，与 `Out.kind` / `Step.phase` 同一口径：
/// serde 宽松、前端按值分支渲染，坏值退化成「待办」而不是反序列化失败。
/// 取值：`pending` | `in_progress` | `done` | `cancelled`。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanTodo {
    #[serde(default)]
    pub id: u32,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub status: String,
}

/// 会话级执行计划：总目标 + 分步待办。
///
/// 挂在**会话**而非轮上——计划天然跨轮次（这轮建的 todo 下轮继续做），
/// 挂在轮上会逼出「跨轮找计划」的检索逻辑。与 `summary` 同级、同生命周期，
/// 由内置工具 `create_plan` / `update_todo` 维护（见 tools.rs）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Plan {
    #[serde(default)]
    pub goal: String,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default)]
    pub todos: Vec<PlanTodo>,
}

/// 待办状态的中文标记（注入 system 与工具回喂共用同一份，保证口径一致）。
/// 未知值按「待办」显示——status 是模型填的，宽一点的退化比报错好。
pub fn plan_status_label(s: &str) -> &str {
    match s {
        "in_progress" => "进行中",
        "done" => "已完成",
        "cancelled" => "已取消",
        _ => "待办",
    }
}

impl Plan {
    /// 从 create_plan 的参数构造一份新计划：空文本待办直接丢弃（不留空洞编号），
    /// id 从 1 连续递增，超限部分裁剪。
    pub fn new(goal: &str, todos: &[String]) -> Plan {
        let now = now_ms();
        Plan {
            goal: goal.trim().chars().take(PLAN_GOAL_MAX_CHARS).collect(),
            created_at: now,
            updated_at: now,
            todos: todos
                .iter()
                .map(|t| t.trim())
                .filter(|t| !t.is_empty())
                .take(PLAN_MAX_TODOS)
                .enumerate()
                .map(|(i, t)| PlanTodo {
                    id: i as u32 + 1,
                    text: t.chars().take(PLAN_TODO_MAX_CHARS).collect(),
                    status: "pending".to_string(),
                })
                .collect(),
        }
    }

    /// 渲染成注入 system 的计划块（方案 §8.3）。
    ///
    /// 这是「计划跨轮存活」的唯一通道：`build_prior` 只回放第 1/3 层，
    /// 工具调用记录（第 2 层）不会回流给模型——不注入，下一轮它就忘了计划。
    /// 头部带「继续」指引：任务中止后（如跑满轮数）用户说「继续」，
    /// 模型要明确知道从第一个未完成的待办接着做（§8.9）。
    pub fn to_prompt_block(&self) -> String {
        let mut out = format!(
            "当前任务计划（可能建立于之前——用户要求继续时，从第一个未完成的待办接着做；\
             每完成一步用 update_todo 更新状态；计划本身有变就用 create_plan 重建）：\n目标：{}",
            if self.goal.is_empty() { "（未填写）" } else { &self.goal }
        );
        for t in &self.todos {
            out.push_str(&format!("\n{}. [{}] {}", t.id, plan_status_label(&t.status), t.text));
        }
        out
    }
}

/// 一个独立对话：拥有自己的系统提示词与轮次记录
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Conversation {
    pub id: String,
    pub title: String,
    pub system_prompt: String,
    pub turns: Vec<Turn>,
    /// 上下文切断时间点：早于该时刻的轮次不参与模型上下文（取代旧的 divider 消息）。
    /// 记录本身仍然保留，便于导出知识库。
    pub context_cleared_at: Option<i64>,
    /// 早期轮次的**压缩摘要**（阶段 2 会话内压缩）。
    ///
    /// 与 `context_cleared_at` 是两件事：清空是**丢弃式切断**（用户主动），
    /// 压缩是**自动行为**——记录一条没少，只是上下文里用这段摘要代替逐轮展开，
    /// 需要原文时仍可 `read_conversation` 或导出取回。
    #[serde(default)]
    pub summary: Option<String>,
    /// 摘要覆盖到的时间点：早于它的轮次已被 `summary` 取代（不含该时刻本身）。
    #[serde(default)]
    pub summarized_upto: Option<i64>,
    /// 会话级执行计划（P1 计划工具组）：目标 + 分步待办，跨轮次存活。
    /// 由 `create_plan` / `update_todo` 两个内置工具维护，每轮注入 system（见 `Plan::to_prompt_block`）。
    #[serde(default)]
    pub plan: Option<Plan>,
    /// 谱系：父会话 id（P2 子会话委派，方案 §10.2）。None = 顶层会话。
    #[serde(default)]
    pub parent_id: Option<String>,
    /// 谱系深度：顶层 0。用于深度闸（spawn 时校验）与「仅顶层重置取消标志」（§10.5）。
    #[serde(default)]
    pub depth: u32,
    /// 旧存档遗留字段：load_all 时迁移进 turns 后清空
    pub messages: Vec<LegacyMessage>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl Default for Conversation {
    fn default() -> Self {
        let now = now_ms();
        Self {
            id: format!("c_{}", now),
            title: "新对话".to_string(),
            system_prompt: String::new(),
            turns: Vec::new(),
            context_cleared_at: None,
            summary: None,
            summarized_upto: None,
            plan: None,
            parent_id: None,
            depth: 0,
            messages: Vec::new(),
            created_at: now,
            updated_at: now,
        }
    }
}

/// 旧存档路径（整份 conversations.json）。仅用于一次性迁移，迁移后改名留底。
fn legacy_path(app: &AppHandle) -> PathBuf {
    app.path()
        .app_data_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join("conversations.json")
}

/// 把旧的一条步骤（Agent 的 chat://tool 形状 或 手动的 gen://step 形状）统一成 Step
fn step_from_legacy(raw: &serde_json::Value, i: usize) -> Step {
    let obj = raw.as_object();
    let get = |k: &str| obj.and_then(|o| o.get(k));
    let name = get("name").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let phase = get("phase").and_then(|x| x.as_str()).unwrap_or("done").to_string();
    // 旧格式里：Agent 步骤带 arguments，手动 gen://step 带 prompt / resolved / host_used
    let source = if get("arguments").is_some() {
        "agent"
    } else {
        "manual"
    }
    .to_string();
    // 除固定字段外全部收进 args 保留
    let mut args = serde_json::Map::new();
    if let Some(o) = obj {
        for (k, v) in o {
            if matches!(k.as_str(), "name" | "phase" | "ms" | "result" | "error" | "unknown" | "repeat") {
                continue;
            }
            args.insert(k.clone(), v.clone());
        }
    }
    Step {
        id: format!("s_{}", i),
        name,
        source,
        phase,
        ms: get("ms").and_then(|x| x.as_u64()),
        args: if args.is_empty() {
            None
        } else {
            Some(serde_json::Value::Object(args))
        },
        result: get("result").and_then(|x| x.as_str()).map(|s| s.to_string()),
        error: get("error").and_then(|x| x.as_str()).map(|s| s.to_string()),
        round: get("round").and_then(|x| x.as_u64()).map(|v| v as u32),
    }
}

/// 旧扁平 messages → Turn 列表：以 user 消息切分轮次，
/// 其后的 process / assistant / error 归入该轮的对应层。错序的历史数据在此自动归位。
pub fn migrate_messages(msgs: &[LegacyMessage]) -> Vec<Turn> {
    let mut turns: Vec<Turn> = Vec::new();
    let mut cur: Option<Turn> = None;
    for m in msgs {
        match m.role.as_str() {
            "user" => {
                if let Some(t) = cur.take() {
                    turns.push(t);
                }
                let mode = if m.content.starts_with("[绘画]") {
                    "image"
                } else if m.content.starts_with("[视频]") {
                    "video"
                } else {
                    "chat"
                };
                cur = Some(Turn {
                    id: new_id("t"),
                    created_at: now_ms(),
                    mode: mode.to_string(),
                    user: TurnUser {
                        text: m.content.clone(),
                        images: m.images.clone(),
                        mode: mode.to_string(),
                        params: None,
                        attachments: None,
                        sent_text: None,
                    },
                    process: Process::default(),
                    outs: Vec::new(),
                });
            }
            "process" => {
                if let Some(t) = cur.as_mut() {
                    if let Some(s) = &m.steps {
                        if let Ok(v) = serde_json::from_str::<Vec<serde_json::Value>>(s) {
                            for (i, raw) in v.iter().enumerate() {
                                t.process.steps.push(step_from_legacy(raw, i));
                            }
                        }
                    }
                }
            }
            "assistant" => {
                if let Some(t) = cur.as_mut() {
                    if let Some(md) = &m.media {
                        let kind = if t.mode == "video" { "video" } else { "image" };
                        t.outs.push(Out {
                            kind: kind.to_string(),
                            text: None,
                            media: Some(md.clone()),
                            usage: None,
                            error: None,
                            round: None,
                            thinking: None,
                        });
                    } else if !m.content.trim().is_empty() {
                        t.outs.push(Out {
                            kind: "text".to_string(),
                            text: Some(m.content.clone()),
                            media: None,
                            usage: m
                                .meta
                                .as_ref()
                                .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok()),
                            error: None,
                            round: None,
                            thinking: None,
                        });
                    }
                }
            }
            "error" => {
                if let Some(t) = cur.as_mut() {
                    t.outs.push(Out {
                        kind: "error".to_string(),
                        text: None,
                        media: None,
                        usage: None,
                        error: Some(m.content.clone()),
                        round: None,
                        thinking: None,
                    });
                }
            }
            // divider 等标记由 context_cleared_at 取代，迁移时忽略
            _ => {}
        }
    }
    if let Some(t) = cur.take() {
        turns.push(t);
    }
    turns
}

// ---------------------------------------------------------------------------
// 持久化：SQLite（<data_dir>/conversations.db）
//
// 以前是整份 conversations.json：改一条也要把全部对话重新序列化写回，数据量一大就是写放大。
// 现在一条对话一行，并且带**行级「未变不写」**——调用方仍然传整份列表进来，
// 但只有内容真变过的那条才会落盘，其余连 UPDATE 都不发。
// ---------------------------------------------------------------------------

/// 上次写库时每条对话的指纹。用来做行级「未变不写」。
static WRITTEN: OnceLock<Mutex<HashSet<(String, String)>>> = OnceLock::new();

fn written() -> &'static Mutex<HashSet<(String, String)>> {
    WRITTEN.get_or_init(|| Mutex::new(HashSet::new()))
}

fn fingerprint(c: &Conversation) -> String {
    serde_json::to_string(c).unwrap_or_default()
}

/// 除固定列之外的部分，整体作为一个 JSON 列存。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ConvBody {
    #[serde(default)]
    turns: Vec<Turn>,
    #[serde(default)]
    context_cleared_at: Option<i64>,
    #[serde(default)]
    messages: Vec<LegacyMessage>,
    /// 早期轮次的压缩摘要（阶段 2）——必须跟着 body 一起存，否则重启后压缩状态丢失
    #[serde(default)]
    summary: Option<String>,
    /// 摘要覆盖到的时间点
    #[serde(default)]
    summarized_upto: Option<i64>,
    /// 会话级执行计划（P1 计划工具组）——必须随 body 落库
    #[serde(default)]
    plan: Option<Plan>,
    /// 谱系：父会话 id（P2 子会话委派）——同上
    #[serde(default)]
    parent_id: Option<String>,
    /// 谱系深度：顶层 0
    #[serde(default)]
    depth: u32,
}

fn load_db(app: &AppHandle) -> Result<Vec<Conversation>, String> {
    let c = db::conn()?;
    let mut stmt = c
        .prepare("SELECT id, title, system_prompt, body, created_at, updated_at FROM conversations")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| {
            let raw: String = r.get(3)?;
            let body: ConvBody = serde_json::from_str(&raw).unwrap_or_default();
            Ok(Conversation {
                id: r.get(0)?,
                title: r.get(1)?,
                system_prompt: r.get(2)?,
                turns: body.turns,
                context_cleared_at: body.context_cleared_at,
                messages: body.messages,
                summary: body.summary,
                summarized_upto: body.summarized_upto,
                plan: body.plan,
                parent_id: body.parent_id,
                depth: body.depth,
                created_at: r.get(4)?,
                updated_at: r.get(5)?,
            })
        })
        .map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for r in rows {
        match r {
            Ok(c) => out.push(c),
            // 单条损坏只跳过它自己，不影响整个库（这正是拆行的好处之一）
            Err(e) => log_line(app, &format!("conversations: 跳过一条无法解析的记录：{}", e)),
        }
    }
    // 与旧存档一致：按最近更新排在前
    out.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    Ok(out)
}

/// 一次性迁移：库为空且旧 `conversations.json` 存在 → 读入并写库，旧文件改名留底（绝不删除）。
fn migrate_legacy(app: &AppHandle) -> Option<(Vec<Conversation>, PathBuf)> {
    let path = legacy_path(app);
    if !path.exists() {
        return None;
    }
    // 复用与 config.json 同一套读取保护：解析失败会先另存 .corrupt 副本
    let loaded = persist::load_json::<Vec<Conversation>>(app, &path, "conversations(legacy)");
    if loaded.value.is_empty() {
        return None;
    }
    log_line(
        app,
        &format!("conversations: 迁移旧存档 {} 条到 conversations.db", loaded.value.len()),
    );
    // 注意：**不在这里改名**。必须由调用方确认写库成功后再改名——
    // 先改名后写库的话，一旦写库失败，数据就只剩 .migrated 文件，下次启动库是空的，
    // 表现为"对话全没了"。
    Some((loaded.value, path))
}

pub fn load_all(app: &AppHandle) -> Vec<Conversation> {
    let mut list = match load_db(app) {
        Ok(v) => v,
        Err(e) => {
            log_line(app, &format!("conversations: 读取数据库失败：{}", e));
            Vec::new()
        }
    };

    // 库是空的 + 存在旧存档 → 迁移（只发生在升级后的第一次启动）
    if list.is_empty() {
        if let Some((legacy, path)) = migrate_legacy(app) {
            list = legacy;
            // 写库成功后才把旧文件改名留底：写失败时旧文件原样保留，下次启动会再迁一次
            if save_all(app, &list).is_ok() {
                let renamed = path.with_file_name("conversations.json.migrated");
                let _ = std::fs::rename(&path, &renamed);
            }
        }
    }

    // 一次性迁移：旧存档只有 messages、没有 turns
    let mut changed = false;
    for c in list.iter_mut() {
        if c.turns.is_empty() && !c.messages.is_empty() {
            c.turns = migrate_messages(&c.messages);
            c.messages.clear();
            changed = true;
        }
    }
    if changed {
        let _ = save_all(app, &list);
    }

    // 记下初始指纹，之后保存时才能判断"这条到底变没变"
    {
        let mut cache = written().lock().unwrap_or_else(|e| e.into_inner());
        cache.clear();
        for c in &list {
            cache.insert((c.id.clone(), fingerprint(c)));
        }
    }
    log_line(app, &format!("conversations: 载入 {} 条", list.len()));
    list
}

// ---------------------------------------------------------------------------
// 导出：对话 → Markdown
// ---------------------------------------------------------------------------

/// 把成对的 `start` / `done`（或 `error`）合并成一条记录：
/// **入参取 start，结果取 done**。
///
/// 为什么必须合并而不是"只留 done"：
/// 入参只写在 start 上——手动生图/生视频链路尤其明显（done 的 args 是 null），
/// 只留 done 会把"当时传了什么参数"全部丢掉；而 start / done 各留一条又会重复。
/// 反过来只留 start 又会丢结果。
pub fn merge_steps(steps: &[Step]) -> Vec<Step> {
    let mut out: Vec<Step> = Vec::new();
    let mut pending: Option<Step> = None;
    for s in steps {
        match s.phase.as_str() {
            "start" => {
                if let Some(p) = pending.take() {
                    out.push(p);
                }
                pending = Some(s.clone());
            }
            "done" | "error" => match pending.take() {
                Some(mut p) if p.name == s.name => {
                    // 配对成功：结果补到 start 那条上
                    p.ms = s.ms.or(p.ms);
                    if p.args.is_none() {
                        p.args = s.args.clone();
                    }
                    p.result = s.result.clone().or(p.result);
                    p.error = s.error.clone().or(p.error);
                    p.phase = s.phase.clone();
                    out.push(p);
                }
                other => {
                    // 名字对不上（或压根没有 start）：旧的收下，这条单独记
                    if let Some(p) = other {
                        out.push(p);
                    }
                    out.push(s.clone());
                }
            },
            // uploaded 等中间阶段不单独成条，其信息已包含在 done 里
            _ => {}
        }
    }
    // 只有 start、没有结果的（调用被中断）：保留，phase 仍是 start，一眼能看出没完成
    if let Some(p) = pending.take() {
        out.push(p);
    }
    out
}

/// 毫秒时间戳 → `YYYY-MM-DD HH:MM`
fn fmt_time(ms: i64) -> String {
    chrono::DateTime::from_timestamp(ms / 1000, 0)
        .map(|d| d.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|| "-".to_string())
}

/// 把一条对话导出成 Markdown。
///
/// 这是 `clear_conversation` 那条注释「记录本身保留（**便于导出知识库**）」的兑现：
/// 清空上下文只切断"自动喂给模型"的内容，记录一条不少，随时可以整体导出成可读文本，
/// 交给别的工具或当资料归档。
pub fn to_markdown(c: &Conversation) -> String {
    let title = if c.title.trim().is_empty() {
        "未命名对话"
    } else {
        c.title.trim()
    };
    let mut out = format!("# {}\n\n", title);
    out.push_str(&format!(
        "> 对话 ID：{}　创建：{}　更新：{}\n\n",
        c.id,
        fmt_time(c.created_at),
        fmt_time(c.updated_at)
    ));
    if !c.system_prompt.trim().is_empty() {
        let sp = c.system_prompt.trim().replace('\n', "\n> ");
        out.push_str(&format!("> 系统提示词：\n> {}\n\n", sp));
    }
    if c.turns.is_empty() {
        out.push_str("（没有轮次记录）\n");
        return out;
    }
    for t in &c.turns {
        if !t.user.text.trim().is_empty() {
            out.push_str(&format!("## 我\n\n{}\n\n", t.user.text));
        }
        for o in &t.outs {
            match o.kind.as_str() {
                "text" => {
                    if let Some(s) = &o.text {
                        if !s.trim().is_empty() {
                            out.push_str(&format!("## 助手\n\n{}\n\n", s));
                        }
                    }
                }
                // 媒体只留占位：导出的目的是文字知识，二进制不进文本
                "image" => out.push_str("## 助手\n\n［生成了一张图片］\n\n"),
                "video" => out.push_str("## 助手\n\n［生成了一个视频］\n\n"),
                "error" => {
                    if let Some(e) = &o.error {
                        out.push_str(&format!("## 错误\n\n{}\n\n", e));
                    }
                }
                _ => {}
            }
        }
        // 工具调用记录：导出是给人看的完整档案，不存在"淹没检索"的问题——
        // 少了它，Agent 当时干过什么在导出里完全没有痕迹。
        // 同样走 merge_steps：入参在 start 上，不能只留 done。
        for s in merge_steps(&t.process.steps) {
            let ms = match s.ms {
                Some(ms) => format!("，{}ms", ms),
                None => String::new(),
            };
            // 触发来源用轮次模式（与界面折叠栏同一口径），不是 step.source
            let trigger = if t.mode == "chat" {
                "模型自主调用"
            } else {
                "手动生成"
            };
            out.push_str(&format!(
                "> 🔧 {}（{}，{}{}）\n",
                s.name, trigger, s.phase, ms
            ));
            if let Some(a) = &s.args {
                let a = match a {
                    serde_json::Value::String(x) => x.clone(),
                    other => other.to_string(),
                };
                out.push_str(&format!("> 参数：{}\n", a.replace('\n', "\n> ")));
            }
            if let Some(r) = &s.result {
                out.push_str(&format!("> 结果：{}\n", r.replace('\n', "\n> ")));
            }
            if let Some(e) = &s.error {
                out.push_str(&format!("> 错误：{}\n", e.replace('\n', "\n> ")));
            }
            out.push('\n');
        }
    }
    out
}

pub fn save_all(app: &AppHandle, list: &[Conversation]) -> std::io::Result<()> {
    let io_err = |e: String| std::io::Error::new(std::io::ErrorKind::Other, e);
    let mut c = match db::conn() {
        Ok(c) => c,
        Err(e) => {
            log_line(app, &format!("conversations: 保存失败（数据库不可用）：{}", e));
            return Err(io_err(e));
        }
    };
    let mut cache = written().lock().unwrap_or_else(|e| e.into_inner());

    let tx = c.transaction().map_err(|e| io_err(e.to_string()))?;
    {
        let mut stmt = tx
            .prepare(
                "INSERT INTO conversations (id, title, system_prompt, body, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(id) DO UPDATE SET
                   title = excluded.title,
                   system_prompt = excluded.system_prompt,
                   body = excluded.body,
                   created_at = excluded.created_at,
                   updated_at = excluded.updated_at",
            )
            .map_err(|e| io_err(e.to_string()))?;
        let mut n = 0usize;
        for c in list {
            let fp = fingerprint(c);
            // 行级「未变不写」：整份列表传进来，但没变的这条一个字节都不写
            if cache.contains(&(c.id.clone(), fp.clone())) {
                continue;
            }
            let body = ConvBody {
                turns: c.turns.clone(),
                context_cleared_at: c.context_cleared_at,
                messages: c.messages.clone(),
                // 压缩状态随 body 落库，否则重启后会丢、又要重新压一遍
                summary: c.summary.clone(),
                summarized_upto: c.summarized_upto,
                // 计划同理：会话级状态，重启后必须还在（方案 §8.5 的落库验收）
                plan: c.plan.clone(),
                // 谱系同理（P2）：子会话身份丢了会从「子任务」区漂进主列表
                parent_id: c.parent_id.clone(),
                depth: c.depth,
            };
            let body = serde_json::to_string(&body).map_err(|e| io_err(e.to_string()))?;
            stmt.execute(rusqlite::params![
                c.id,
                c.title,
                c.system_prompt,
                body,
                c.created_at,
                c.updated_at
            ])
            .map_err(|e| io_err(e.to_string()))?;
            cache.insert((c.id.clone(), fp));
            n += 1;
        }

        // 列表里已经没有的，从库里删掉
        let keep: HashSet<&str> = list.iter().map(|x| x.id.as_str()).collect();
        let existing: Vec<String> = {
            let mut q = tx
                .prepare("SELECT id FROM conversations")
                .map_err(|e| io_err(e.to_string()))?;
            let rows = q
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(|e| io_err(e.to_string()))?;
            rows.filter_map(|r| r.ok()).collect()
        };
        for id in existing {
            if !keep.contains(id.as_str()) {
                tx.execute("DELETE FROM conversations WHERE id = ?1", [&id])
                    .map_err(|e| io_err(e.to_string()))?;
                cache.retain(|(k, _)| k != &id);
                n += 1;
            }
        }
        if n > 0 {
            log_line(app, &format!("conversations: 落盘 {} 条（其余未变，跳过）", n));
        }
    }
    tx.commit().map_err(|e| io_err(e.to_string()))?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;

    fn step(name: &str, phase: &str, args: Option<serde_json::Value>, result: Option<&str>) -> Step {
        Step {
            id: format!("{name}-{phase}"),
            name: name.to_string(),
            source: "agent".to_string(),
            phase: phase.to_string(),
            ms: None,
            args,
            result: result.map(|s| s.to_string()),
            error: None,
            round: None,
        }
    }

    /// start / done 必须合并成一条：入参来自 start，结果来自 done。
    /// 只留 done 会把"当时传了什么参数"全部丢掉（导出时就看不到了）。
    #[test]
    fn start_and_done_are_merged() {
        let steps = vec![
            step("generate_image", "start", Some(serde_json::json!({ "prompt": "a cat" })), None),
            step("generate_image", "done", None, Some("已生成")),
        ];
        let out = merge_steps(&steps);
        assert_eq!(out.len(), 1, "配对后只应剩一条");
        assert_eq!(out[0].phase, "done");
        assert_eq!(out[0].result.as_deref(), Some("已生成"));
        let args = out[0].args.as_ref().expect("入参必须保留在合并后的那条上");
        assert_eq!(args["prompt"], serde_json::json!("a cat"));
    }

    /// 只有 start、没有 done（调用被中断/被拒）：必须保留，且 phase 仍是 start，
    /// 一眼能看出"这步没完成" —— 不能因为没结果就整条丢掉。
    #[test]
    fn lone_start_is_kept() {
        let steps = vec![step("web_fetch", "start", Some(serde_json::json!({ "url": "x" })), None)];
        let out = merge_steps(&steps);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].phase, "start");
        assert!(out[0].result.is_none());
    }

    /// 名字对得上才合并：不同工具的步骤不能互相吞掉。
    #[test]
    fn mismatched_names_are_not_merged() {
        let steps = vec![
            step("web_search", "start", None, None),
            step("web_fetch", "done", None, Some("ok")),
        ];
        let out = merge_steps(&steps);
        assert_eq!(out.len(), 2);
    }

    /// 计划构造：空文本待办丢弃不留空洞编号；超限裁剪；id 从 1 连续递增。
    #[test]
    fn plan_new_numbers_skips_and_clips() {
        let todos: Vec<String> = (1..=25).map(|i| format!("步骤{}", i)).collect();
        let p = Plan::new("整理相册", &todos);
        assert_eq!(p.todos.len(), PLAN_MAX_TODOS, "超过 20 条的部分必须裁掉");
        assert_eq!(p.todos[0].id, 1);
        assert_eq!(p.todos.last().unwrap().id, PLAN_MAX_TODOS as u32);
        assert_eq!(p.todos[0].status, "pending");

        // 空白待办直接丢弃，后续编号顺延补上（不会出现 1、3、4 这种空洞）
        let p2 = Plan::new("写周报", &["查数据".into(), "   ".into(), "写正文".into()]);
        assert_eq!(p2.todos.len(), 2);
        assert_eq!(p2.todos[1].id, 2);
        assert_eq!(p2.todos[1].text, "写正文");
    }

    /// 计划注入块：状态标记正确；无待办 / 未知状态不炸（按「待办」退化）。
    #[test]
    fn plan_prompt_block_marks_status() {
        let mut p = Plan::new("写报告", &["查资料".into(), "写正文".into()]);
        p.todos[0].status = "done".to_string();
        p.todos[1].status = "in_progress".to_string();
        let block = p.to_prompt_block();
        assert!(block.contains("目标：写报告"), "块里要有目标：{block}");
        assert!(block.contains("1. [已完成] 查资料"), "done 要标「已完成」：{block}");
        assert!(block.contains("2. [进行中] 写正文"), "in_progress 要标「进行中」：{block}");
        // 「继续」指引（§8.9）：任务中止后用户说继续，模型要知道从未完成的第一步接
        assert!(
            block.contains("从第一个未完成的待办接着做"),
            "头部要带继续指引：{block}"
        );

        // 只有目标、没有待办：块仍然完整（不会出现悬空列表）
        let bare = Plan::new("想清楚再说", &[]);
        assert!(bare.to_prompt_block().contains("目标：想清楚再说"));

        // 模型填了未知状态：按「待办」退化，而不是丢行或报错
        let mut odd = Plan::new("g", &["x".into()]);
        odd.todos[0].status = "一半".to_string();
        assert!(odd.to_prompt_block().contains("[待办]"));
    }

    /// 分轮消息流（§13.2）的向后兼容：旧存档 JSON 没有 round / thinking 字段，
    /// 反序列化必须得到 None（老会话走原有渲染路径，外观不变）。
    #[test]
    fn out_and_step_old_json_has_no_round() {
        let out: Out = serde_json::from_str(
            r#"{"kind":"text","text":"你好"}"#,
        )
        .expect("旧形态 Out 必须可解析");
        assert!(out.round.is_none());
        assert!(out.thinking.is_none());

        let step: Step = serde_json::from_str(
            r#"{"name":"web_search","source":"agent","phase":"done"}"#,
        )
        .expect("旧形态 Step 必须可解析");
        assert!(step.round.is_none());

        // 新形态正常往返
        let out: Out = serde_json::from_str(
            r#"{"kind":"text","text":"hi","round":2,"thinking":"想想"}"#,
        )
        .unwrap();
        assert_eq!(out.round, Some(2));
        assert_eq!(out.thinking.as_deref(), Some("想想"));
    }
}

//! Agent：function calling 主循环 与 工具相关的全部逻辑。
//!
//! 从 `lib.rs` 拆出来的第一段，计划见 `docs/巨石文件拆分计划.md`。
//!
//! 拆分判据是**变化原因**：这几段同属"工具怎么下发、怎么执行、结果怎么处理"，
//! 与"命令注册 / 窗口几何 / 插件拉起"是几件不同的事，混在一起只会互相干扰——
//! 改一个工具策略要在两千多行的文件里翻找，就是这么来的。
//!
//! 本轮只做**搬运**：位置变了，逻辑一行未改。

use futures_util::future::join_all;
use serde_json::{json, Value as Json};
use std::collections::HashMap;
use tauri::{AppHandle, Emitter, Manager};

use crate::{config, ensure_plugin_ready, plugin, provider, tools, AppState};

/// 完全相同的调用（工具名 + 参数 + 结果）连续出现几次开始**警告**模型 ——
/// 先给它一次自我纠正的机会（参考 Joshu `core/agent.py` 的 `LOOP_WARN`）。
const LOOP_WARN: usize = 3;

/// 连续几次后**强制终止**整个循环。
///
/// 这是 `max_rounds` 之外的第二道闸：轮数上限只管"总共跑几轮"，
/// 挡不住"每轮都做同一件没用的事"。实测出现过连续 18 次相同调用空转的死循环，
/// 有这道闸会在第 5 次就切断（参考 Joshu 的 `LOOP_STOP`）。
const LOOP_STOP: usize = 5;

/// 跑一轮对话，并支持 function calling 工具循环：
/// 把「启用插件声明的工具 + 内置工具」透传给模型；若模型发起 tool_call，就路由到对应实现方执行，
/// 再把结果回填继续下一轮，直到模型不再要求工具（或达轮数上限，防死循环）。
/// 核心只负责"透传 + 路由"，不含任何具体工具实现。
///
/// 是否透传由 `AppConfig.agent` 决定（不再硬编码）：
/// - `enabled=false` → 一份工具都不声明，等价纯对话；
/// - `tool_choice` / `max_rounds` 也取自配置；
/// - `disabled_tools` 里的名字会被单独剔除（内置与插件通用）。

/// 规整模型给出的 tool_call `arguments`，确保它**一定是一段合法的 JSON 字符串**。
///
/// 为什么必须有这一步：模型偶尔会给出空串、被截断的半截 JSON、或未转义的伪 JSON。
/// 我们执行工具时解析失败会退化成空对象（容错，工具照常返回"缺少参数"让模型重试），
/// 但如果回写进 `messages` 时**原样透传**这个非法串，下一轮请求会被 provider 以
/// 「Assistant tool call arguments must be valid JSON」400 拒绝。
///
/// **执行侧与回传侧必须用同一套规整**，否则就会出现「本地没报错、provider 报 400」。
/// 参数被修复到"可用"的方式 —— **决定能否放心执行**。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Repair {
    /// 原样就是合法 JSON 对象（或本来就是空），内容可信
    None,
    /// 靠转义字符串内的裸换行才合法：内容可信，可正常执行
    Escaped,
    /// 靠**补全**未闭合的括号 / 引号才合法 —— 内容多半被截断、**可能残缺**，
    /// 写入类工具必须拒绝执行（见 `is_write_like_tool`）
    Closed,
    /// 怎么都修不好
    Failed,
}

/// 分级修复模型的 arguments：能修则修，并告诉调用方"是靠哪一档修好的"。
///
/// 为什么要分档：此前一律降级成 `{}`，于是把「半截 JSON（被截断）」谎报成
/// 「你一个参数都没传」——模型按提示原样重发同样巨大的内容 → 再次截断 →
/// 实测出现过连续 18 次的死循环。分档后才能给出**与真实错误一致**的提示。
fn repair_arguments(raw: &str) -> (String, Repair) {
    let text = raw.trim();
    if text.is_empty() {
        return ("{}".to_string(), Repair::None);
    }
    if is_json_object(text) {
        return (text.to_string(), Repair::None);
    }
    // 先转义字符串内的裸换行（多行代码 / HTML 天然如此）
    let escaped = escape_newlines_in_strings(text);
    if is_json_object(&escaped) {
        return (escaped, Repair::Escaped);
    }
    // 再尝试补全未闭合的括号 / 引号（流式截断的典型形态）
    let closed = close_truncated_json(&escaped);
    if is_json_object(&closed) {
        return (closed, Repair::Closed);
    }
    ("{}".to_string(), Repair::Failed)
}

fn is_json_object(s: &str) -> bool {
    serde_json::from_str::<Json>(s)
        .map(|v| v.is_object())
        .unwrap_or(false)
}

/// 补全被截断的 JSON：逐字符扫描，用栈记下未闭合的 `{` `[`，结尾逆序补回；
/// 若有未闭合的字符串则补上引号。
///
/// 移植自 Joshu `core/tool_repair.py::_close()` —— 它注释里点名的场景正是
/// "a missing closing brace when output was cut off"，与流式传输把 arguments
/// 截断时的形态完全一致（例如只收到 `{"path": "a.html"`）。
///
/// **注意**：补全只用于「弄清模型意图、给出精确报错」，不等于内容完整 ——
/// 见 `Repair::Closed`：写入类工具必须拒绝执行，否则会用半截内容覆盖用户文件。
fn close_truncated_json(text: &str) -> String {
    let mut stack: Vec<char> = Vec::new();
    let mut in_string = false;
    let mut escaped = false;
    for ch in text.chars() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
        } else if ch == '"' {
            in_string = true;
        } else if ch == '{' {
            stack.push('}');
        } else if ch == '[' {
            stack.push(']');
        } else if (ch == '}' || ch == ']') && !stack.is_empty() {
            stack.pop();
        }
    }
    let mut out = text.to_string();
    if in_string {
        out.push('"');
    }
    // 截断常停在 `"xxx",` 这种半截处：先去掉尾部残留的逗号，再逆序补回括号
    let trimmed = out.trim_end().trim_end_matches(',').to_string();
    let mut closed = trimmed;
    for c in stack.into_iter().rev() {
        closed.push(c);
    }
    closed
}

/// 有副作用的写入类工具：参数若靠"补全截断"才可用，**绝不能执行**。
/// 补全只能说明模型想写什么，无法保证 `content` 本身完整 ——
/// 照着半截内容写入等于用残文件覆盖用户数据，比失败更糟。
fn is_write_like_tool(name: &str) -> bool {
    matches!(name, "write_file" | "edit_file" | "delete_file")
}

/// 原始 arguments 是否"本来就是空的" —— 必须与"传了但格式坏"区分开：
/// 两者的提示必须不同，否则模型会朝错误的方向重试。
fn is_blank_args(raw: &str) -> bool {
    let t = raw.trim();
    t.is_empty() || t == "{}" || t == "null"
}

fn sanitize_arguments(raw: &str) -> String {
    repair_arguments(raw).0
}

/// 把 JSON **字符串内部**的裸换行转义成 `\n`（字符串外的结构换行原样保留）。
///
/// 用简单的状态机区分"在字符串里"和"在结构里"，避免把合法的格式化换行也误伤。
/// 这是修复「模型把多行代码直接塞进 JSON 字符串」的关键一步。
fn escape_newlines_in_strings(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_string = false;
    let mut escaped = false;
    for ch in raw.chars() {
        if !in_string {
            if ch == '"' {
                in_string = true;
            }
            out.push(ch);
            continue;
        }
        // 以下都在字符串内
        if escaped {
            out.push(ch);
            escaped = false;
        } else if ch == '\\' {
            out.push(ch);
            escaped = true;
        } else if ch == '"' {
            out.push(ch);
            in_string = false;
        } else if ch == '\n' {
            out.push_str("\\n");
        } else if ch == '\r' {
            // 回车直接丢弃（Windows 换行的一部分）
        } else {
            out.push(ch);
        }
    }
    out
}

/// 阶段 3：规则粗筛未命中时，回落到 LLM 做一次**轻量路由推理**。
///
/// 让模型只做一件事：从给定清单里选出最匹配的意图名。
/// 成功则返回该意图的候选工具集；无法判断或调用失败 → 返回 `None`，
/// 调用方据此保持全量工具 —— **路由只是优化手段，绝不能因为路由失败就让对话进行不下去**。
async fn route_by_llm(
    app: &AppHandle,
    base_url: &str,
    api_key: &str,
    model: &str,
    message: &str,
) -> Option<Vec<&'static str>> {
    let system = format!(
        "你是意图分类器。只从下面清单里选出最匹配用户消息的一个意图，\
         并且**只输出意图名本身**（不要解释、不要标点、不要 JSON 包裹）。\
         若确实都不匹配，输出 NONE。\n\n意图清单：\n{}",
        crate::router::intent_catalog()
    );
    let msgs = vec![
        json!({ "role": "system", "content": system }),
        json!({ "role": "user", "content": message }),
    ];

    match provider::chat_once(base_url, api_key, model, msgs).await {
        Ok(raw) => {
            let cleaned = raw.trim().trim_matches('"').trim();
            if cleaned.is_empty() || cleaned == "NONE" {
                return None;
            }
            // 容错：模型可能回「文件修改」，也可能回「意图：文件修改」这类带前后缀的文本
            let matched = crate::router::ROUTE_RULES
                .iter()
                .find(|r| cleaned.contains(r.intent))
                .map(|r| r.intent);
            let tools = matched.and_then(crate::router::tools_for_intent);
            crate::config::log_line(
                app,
                &format!("router: LLM 辅助路由 → 意图 {:?}，工具集 {:?}", matched, tools),
            );
            tools
        }
        Err(e) => {
            crate::config::log_line(
                app,
                &format!("router: LLM 辅助路由失败（{}），保持全量工具", e),
            );
            None
        }
    }
}

/// 跑满轮数且收尾总结也失败/为空时的兜底文案（agent.md 待办⑫）。
///
/// 这是「任何路径都有文字收尾」的最后一道：用户至少要知道为什么停、以及还能继续。
fn max_rounds_notice(max_rounds: u32) -> String {
    format!(
        "本轮对话已达到工具调用轮数上限（{} 轮），在此停止。已完成的工具调用结果都记录在\
         过程记录里，可以看到进展到哪一步；直接继续提问，即可让它接着处理。",
        max_rounds
    )
}

/// 技能清单注入的上限：再多就截断注明（防技能库大了把 system 刷成清单墙）。
const SKILL_CATALOG_MAX: usize = 30;

/// 构造技能清单的 system 注入块（P3 渐进式披露，方案 §9.2）。
///
/// 只列 trigger + 说明各一行——常驻成本与技能体积解耦，这正是渐进披露的核心收益；
/// 技能正文永远不进上下文，要用先 `read_skill` 读全文（libr-Agent「禁止凭描述行动」
/// 纪律的移植）。绘图/视频模式的技能**不进清单**：它们是手动链路的提示词模板，
/// 模型自主"执行"没有意义。返回 `None` = 没有可列的（空库 / 全是媒体技能），不注入。
fn skill_catalog_hint(skills: &[config::Skill]) -> Option<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut clipped = 0usize;
    for s in skills {
        if matches!(s.mode, Some(config::MediaMode::Image) | Some(config::MediaMode::Video)) {
            continue;
        }
        if lines.len() >= SKILL_CATALOG_MAX {
            clipped += 1;
            continue;
        }
        let desc = if s.desc.trim().is_empty() {
            s.name.trim()
        } else {
            s.desc.trim()
        };
        lines.push(format!("- {} — {}", s.trigger, desc));
    }
    if lines.is_empty() {
        return None;
    }
    let mut out = String::from(
        "可用技能（用户消息与某技能的说明匹配时可以主动采用；\
         采用前必须先调 read_skill 读它的全文，按技能指示行事，禁止只凭这里的说明就动手）：\n",
    );
    out.push_str(&lines.join("\n"));
    if clipped > 0 {
        out.push_str(&format!(
            "\n（还有 {} 个技能未列出；用 read_skill 传一个不存在的触发名可拿到完整清单）",
            clipped
        ));
    }
    Some(out)
}

/// 子会话生命周期状态（P2b，§14.1）。Done/Failed 携带最终文本/原因，
/// check_session 取结果与前端徽章共用同一份。
#[derive(Debug, Clone)]
pub enum SpawnStatus {
    Running,
    Done(String),
    Failed(String),
    /// 被 stop_session 主动停止（工具第二批，决策点 D1）：正常收尾而非失败，
    /// 前端徽章单独一档灰色，不与 failed 混淆。
    Stopped,
}

impl SpawnStatus {
    /// 事件载荷与前端徽章用的短标签
    pub fn label(self: &Self) -> &'static str {
        match self {
            SpawnStatus::Running => "running",
            SpawnStatus::Done(_) => "done",
            SpawnStatus::Failed(_) => "failed",
            SpawnStatus::Stopped => "stopped",
        }
    }
}

/// 子会话注册表条目（AppState.spawns）。status 用内部可变（后台任务与
/// check_session 跨线程读写）；done 用于 check_session 的等待唤醒；
/// cancel 是这个子会话**独立**的取消标志（stop_session 置位；停止按钮经
/// cancel_turn 扇出兜底），与全局 state.cancel 分离后子会话才能被单独停。
pub struct SpawnEntry {
    pub status: std::sync::Mutex<SpawnStatus>,
    pub title: String,
    pub parent: String,
    pub done: tokio::sync::Notify,
    pub cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

/// 一批 tool_calls 的执行结局：全部回填完毕继续下一轮，还是提前带文案结束整轮
/// （熔断强停 / 用户取消）。提前结束的文案就是返回给用户的内容。
enum BatchOutcome {
    Done,
    Early(String),
}

/// 一轮的叙述（分轮消息流，方案 §13）：模型在**非最终轮**输出的思考与说明文字
/// （「接下来要做什么」）。最终轮不走这里，走 RunOutcome 的 final_* 字段。
#[derive(Debug, Clone)]
pub(crate) struct RoundNote {
    /// 第几轮（1 起）
    pub round: u32,
    /// 该轮思考（reasoning_content；无则 None）
    pub thinking: Option<String>,
    /// 该轮说明文字（可能为空——纯思考轮）
    pub text: String,
}

/// run_conversation 的结果。分轮改造后字段渐多，收拢成结构体（§13.4）：
/// rounds 只含非最终轮的叙述；最终轮的文本/思考在 final_* 里，由调用方
/// 写成带 usage 的最终 Out。
pub(crate) struct RunOutcome {
    /// 最终答复（自然收尾 / 收尾总结 / 兜底文案 / 提前终止文本）
    pub final_text: String,
    /// 最终轮的思考（无则空串）
    pub final_thinking: String,
    pub usage: provider::Usage,
    /// 过程步骤（quiet 模式由调用方落库；普通模式由前端落库，此处仅供参考）
    pub steps: Vec<crate::store::Step>,
    /// 非最终轮的叙述，按轮序
    pub rounds: Vec<RoundNote>,
}

/// 内置工具里允许并行的**纯读白名单**（agent.md 待办④）。
///
/// 刻意排除：
/// - `write_file` / `edit_file`：有副作用，且与同批其它调用有先后顺序语义；
/// - `generate_image` / `generate_video`：共享「同 prompt 去重」状态，且媒体事件有顺序；
/// - 名单外的名字（含幻觉工具）：回喂纠错逻辑在串行路径上。
fn is_parallel_safe_builtin(name: &str) -> bool {
    matches!(
        name,
        "get_datetime"
            | "calculator"
            | "search_conversations"
            | "read_conversation"
            | "read_conversation_steps"
            | "read_file"
            | "read_clipboard"
            | "glob"
            | "search_content"
            // 子会话委派（P2 §10.3）：同批多个 spawn 互不相干（各自子会话），
            // 正是 divide-conquer 的并行形态
            | "spawn_session"
            // think 无副作用；scratch_list 纯读（§17）
            | "think"
            | "scratch_list"
    )
}

/// 意图路由裁剪时该工具是否保留（#9，对比分析清单）：
/// 内置工具按意图白名单裁；**插件工具一律保留**——路由表是静态的内置名单，
/// 命中任一意图就把 web_search 这类插件工具裁掉，联网能力会在「搜一下」
/// （命中文件定位）这类消息下直接消失（真机可复现的可用性倒退）。
/// 插件本就稀少且声明即用，不参与意图裁剪。
pub(crate) fn routing_keeps(origin: &tools::ToolOrigin, name: &str, allowed: &[&str]) -> bool {
    match origin {
        tools::ToolOrigin::Plugin(_) => true,
        tools::ToolOrigin::Builtin => allowed.iter().any(|n| *n == name),
    }
}

/// 单个 tool_call 是否「并行安全」：
/// - 插件工具是无状态 HTTP sidecar，天然可并发；但**配置了「调用前征求确认」的不并行**
///   ——审批弹窗必须一个一个来；
/// - 内置工具只放行纯读白名单（同样排除配置了审批的）。
/// 批内任何一个调用不安全，整批都走串行（见 `execute_tool_batch`）——保守但简单，
/// 不做逐调用混排（那要把审批 / 去重 / 熔断全部改成并发安全，复杂度不成比例）。
/// 该工具的相同调用在批内去重（§16.8）：纯读/查询类重复执行纯属浪费且
/// 结果灌爆上下文（真机：一次 3 个相同 read_file = 3×200 行）；写入类与
/// 媒体类不去重（写入可能有顺序语义，媒体已有各自去重）。
fn dedupable_tool(name: &str) -> bool {
    !matches!(name, "write_file" | "edit_file" | "delete_file" | "generate_image" | "generate_video")
}

/// 服务错误是否可自动续接（§16.17）：429/5xx/网络与超时 → 重试有意义；
/// 400/401/403 等参数与鉴权错误重试也不会好 → 立即失败。
/// 错误文本形态来自 provider："服务返回 {code}：..." / "请求失败：..." / "超过 N 秒..."
pub(crate) fn is_retryable_service_error(e: &str) -> bool {
    if let Some(rest) = e.strip_prefix("服务返回 ") {
        let code = rest
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect::<String>()
            .parse::<u16>()
            .unwrap_or(0);
        return code == 429 || (500..=599).contains(&code);
    }
    // 网络/超时类："请求失败：..." / "超过 N 秒没有收到任何数据..."
    e.starts_with("请求失败") || e.contains("没有收到任何数据")
}

/// 轮内压缩的切分计划（§16.11）：head = [0..head_end) 保留（system + 任务原文），
/// [head_end..tail_start) 压缩为摘要，[tail_start..] 保留（最近 keep_groups 组原文）。
pub(crate) struct CompactSplit {
    pub head_end: usize,
    pub tail_start: usize,
}

/// 组边界 = 任意非 tool 消息（assistant / user 开新组，tool 结果附属前组）——
/// 保证组边界**永不切开 tool_calls/tool 配对**（OpenAI 协议硬约束）。
pub(crate) fn plan_compact_split(messages: &[Json], keep_groups: usize) -> Option<CompactSplit> {
    let sys_end = if messages
        .first()
        .and_then(|m| m.get("role"))
        .and_then(|r| r.as_str())
        == Some("system")
    {
        1
    } else {
        0
    };
    let first_user = (sys_end..messages.len())
        .find(|&i| messages[i].get("role").and_then(|r| r.as_str()) == Some("user"));
    let head_end = match first_user {
        Some(i) => i + 1,
        None => sys_end,
    };
    if head_end >= messages.len() {
        return None;
    }
    let mut groups: Vec<(usize, usize)> = Vec::new(); // (start, end_exclusive)
    let mut g_start = head_end;
    for i in head_end..messages.len() {
        let role = messages[i].get("role").and_then(|r| r.as_str()).unwrap_or("");
        if role != "tool" && i > g_start {
            groups.push((g_start, i));
            g_start = i;
        }
    }
    groups.push((g_start, messages.len()));
    if groups.len() <= keep_groups {
        return None;
    }
    Some(CompactSplit {
        head_end,
        tail_start: groups[groups.len() - keep_groups].0,
    })
}

/// 轮内预检压缩（§16.11，对齐 libr preflight compaction）：在途消息估算超预算时，
/// 把「任务原文之后、最近 2 组之前」的过程消息压成摘要再继续。失败不打断任务。
#[allow(clippy::too_many_arguments)]
async fn maybe_compact_turn(
    app: &AppHandle,
    messages: &[Json],
    budget_tokens: u64,
    base_url: &str,
    api_key: &str,
    model: &str,
    quiet: bool,
    round: u32,
    conv_id: &str,
    turn_id: Option<&str>,
    quiet_steps: &mut Vec<crate::store::Step>,
) -> Option<Vec<Json>> {
    let est: u64 = messages
        .iter()
        .map(|m| provider::estimate_tokens(&serde_json::to_string(m).unwrap_or_default()))
        .sum();
    if est <= budget_tokens {
        return None;
    }
    let split = plan_compact_split(messages, 2)?;
    let mid = &messages[split.head_end..split.tail_start];
    let mid_est: u64 = mid
        .iter()
        .map(|m| provider::estimate_tokens(&serde_json::to_string(m).unwrap_or_default()))
        .sum();
    if mid_est < 800 {
        return None; // 中段太薄，不值得一次摘要请求
    }
    let mut blob = String::new();
    for m in mid {
        let role = m.get("role").and_then(|r| r.as_str()).unwrap_or("?");
        let raw = serde_json::to_string(m).unwrap_or_default();
        blob.push_str(&format!("[{}] {}
", role, raw.chars().take(4000).collect::<String>()));
    }
    let prompt = format!(
        "以下是同一任务执行过程中的部分消息（JSON 行，含 assistant 工具调用与 tool 结果）。         请压缩成一段摘要，必须保留：涉及的文件路径与行号、关键数值、得出的结论、         已完成与未完成的事项。客观陈述，600 字以内。\n\n{blob}"
    );
    let msgs = vec![json!({ "role": "user", "content": prompt })];
    let Ok((sum, _)) = provider::chat_once_ex(base_url, api_key, model, msgs).await else {
        config::log_line(app, "compact: 轮内摘要请求失败，跳过本次压缩");
        return None;
    };
    if sum.trim().is_empty() {
        return None;
    }
    let mut out: Vec<Json> = messages[..split.head_end].to_vec();
    out.push(json!({
        "role": "user",
        "content": format!(
            "（系统提示：以下是本任务前段过程的压缩摘要；其后是最近几轮原文。）\n{}",
            sum.trim()
        )
    }));
    out.extend_from_slice(&messages[split.tail_start..]);
    config::log_line(
        app,
        &format!(
            "compact: 第 {round} 轮预检触发（{est} tokens 超预算 {budget_tokens}）：压缩 {} 条消息 → 摘要 {} 字",
            mid.len(),
            sum.trim().chars().count()
        ),
    );
    record_step(
        app,
        quiet,
        quiet_steps,
        round,
        conv_id,
        turn_id,
        "done",
        "compact",
        "agent",
        json!({
            "result": format!(
                "轮内压缩：{} 条消息 → 摘要 {} 字（预算 {budget_tokens}，压缩前 {est}）",
                mid.len(),
                sum.trim().chars().count()
            ),
            "ms": 0
        }),
    );
    Some(out)
}

/// 续做消息判定（§16.16）：「继续 / 接着 / continue」开头的消息，
/// 语义是"从上次断点接着做"——触发进度快照注入。
fn is_continuation(text: &str) -> bool {
    let t = text.trim();
    t.starts_with("继续") || t.starts_with("接着") || t.starts_with("continue")
}

/// 构建上一次执行的进度快照（§16.16）：从持久化数据拼装断点状态——
/// 步骤尾（done/error 各工具与结果）、最后说明、中断原因、便签、未读完的文件。
/// 模型据此从断点接着做，而不是重跑一遍。排除当前轮（exclude_turn）。
fn build_progress_digest(app: &AppHandle, conv_id: &str, exclude_turn: &str) -> Option<String> {
    let state = app.state::<AppState>();
    let convs = state.conversations.lock().unwrap_or_else(|e| e.into_inner());
    let c = convs.iter().find(|x| x.id == conv_id)?;
    // 当前轮之前、最近一个有活动（步骤或产出）的轮
    let t = c
        .turns
        .iter()
        .rev()
        .find(|t| t.id != exclude_turn && (!t.process.steps.is_empty() || !t.outs.is_empty()))?;
    let mut lines: Vec<String> = Vec::new();
    // 中断原因（有错误产出时）
    if let Some(o) = t.outs.iter().find(|o| o.kind == "error") {
        lines.push(format!(
            "- 上轮因错误中断：{}",
            o.error
                .as_deref()
                .unwrap_or("未知")
                .chars()
                .take(100)
                .collect::<String>()
        ));
    }
    // 步骤尾：只取 done/error（start 是过程占位），最近 5 条
    let dones: Vec<&crate::store::Step> = t
        .process
        .steps
        .iter()
        .filter(|s| s.phase == "done" || s.phase == "error")
        .collect();
    for s in dones.iter().rev().take(5).rev() {
        let r = s.result.as_deref().or(s.error.as_deref()).unwrap_or("");
        lines.push(format!(
            "- {}（{}）：{}",
            s.name,
            s.phase,
            r.chars().take(80).collect::<String>()
        ));
    }
    // 最后说明（模型停在哪句话上）
    if let Some(last) = t
        .outs
        .iter()
        .filter(|o| o.kind == "text")
        .filter_map(|o| o.text.as_deref())
        .last()
    {
        lines.push(format!(
            "- 最后说明：{}",
            last.chars().take(100).collect::<String>()
        ));
    }
    // 工作便签（§17）：条目标题 + 查看指引
    if let Ok(sp) = crate::tools::scratch_path(app, conv_id) {
        let notes = crate::tools::scratch_load(&sp);
        if !notes.is_empty() {
            lines.push(format!(
                "- 工作便签 {} 条：{}",
                notes.len(),
                notes
                    .iter()
                    .map(|n| format!("#{} {}", n.id, n.title))
                    .collect::<Vec<_>>()
                    .join("；")
            ));
            lines.push("- （用 scratch_list 查看便签全文）".to_string());
        }
    }
    // 未读完的文件（§16.9 read_pages）：本会话的续读位置
    {
        let pages = state.read_pages.lock().unwrap_or_else(|e| e.into_inner());
        let prefix = format!("{}|", conv_id);
        let reading: Vec<String> = pages
            .iter()
            .filter(|(k, _)| k.starts_with(&prefix))
            .map(|(k, (_, next))| {
                format!(
                    "{}（从第 {} 行续读）",
                    &k[prefix.len()..],
                    next
                )
            })
            .collect();
        if !reading.is_empty() {
            lines.push(format!("- 未读完的文件：{}", reading.join("；")));
        }
    }
    if lines.is_empty() {
        return None;
    }
    Some(format!(
        "上一次执行的进度快照（步骤尾与其结果）：\n{}\n\n请从这里接着做：\
         未完成的部分继续完成，不要重做已完成的部分；上下文不够时用 scratch_list / read_file 恢复细节。",
        lines.join("\n")
    ))
}

/// 解析视觉工具结果里的帧图路径（§视觉注入）：结果 JSON 的 images[].path，
/// 上限 12 张（与 video_frames 的抽帧上限一致）。非 JSON 或无图 → None。
/// present_interactive（工具第二批）：把 present_id 注入参数对象（字符串形式）。
/// 解析失败原样返回——后续 repair/报错路径会处理坏参数，注入不负责救。
fn with_present_id(raw: &str, id: &str) -> String {
    match serde_json::from_str::<Json>(raw) {
        Ok(Json::Object(mut o)) => {
            o.insert("present_id".to_string(), json!(id));
            Json::Object(o).to_string()
        }
        _ => raw.to_string(),
    }
}

fn parse_vision_images(raw: &str) -> Option<Vec<String>> {
    let v: Json = serde_json::from_str(raw).ok()?;
    let arr = v.get("images")?.as_array()?;
    let paths: Vec<String> = arr
        .iter()
        .filter_map(|x| x.get("path").and_then(|p| p.as_str()).map(|s| s.to_string()))
        .collect();
    if paths.is_empty() { None } else { Some(paths) }
}

/// 识别「视觉注入」消息（§视觉注入）：剥离降级时用。
/// 注入消息的形态特征：user 角色 + content 数组 + 首元素是注入指引文本。
fn is_injected_vision_msg(m: &Json) -> bool {
    m.get("role").and_then(|r| r.as_str()) == Some("user")
        && m.get("content")
            .and_then(|c| c.as_array())
            .and_then(|a| a.first())
            .and_then(|f| f.get("text"))
            .and_then(|t| t.as_str())
            .unwrap_or("")
            .starts_with("（系统提示：以下是工具")
}

/// 视觉注入（§视觉注入）：把工具产出的帧图转 base64 注入消息（user 角色），
/// 并解析 vision 槽端点供调用方切换后续轮次。返回 None = 未注入
/// （vision 槽未配置 / 帧图不可读 / 路径越界）——模型继续用文本结果。
async fn inject_vision_frames(
    app: &AppHandle,
    messages: &mut Vec<Json>,
    pid: &str,
    tool_name: &str,
    image_paths: &[String],
) -> Option<(String, String, String)> {
    use base64::Engine as _;
    let state = app.state::<AppState>();
    // 白名单：帧图必须落在产出它的插件目录内（防任意文件读取）。
    // 例外（工具第二批）：内置工具没有插件目录——capture_screen 的截图统一
    // 写在 <data_dir>/screenshots/，以它为白名单前缀（产出与校验共用这一个定义）。
    let prefix: String = if pid.is_empty() {
        crate::tools::screenshots_dir(app)
            .to_string_lossy()
            .replace('/', "\\")
            .to_lowercase()
    } else {
        let plugin_dir = state
            .plugins
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .find_by_provider_id(pid)?
            .dir
            .clone();
        plugin_dir.to_string_lossy().replace('/', "\\").to_lowercase()
    };
    // vision 槽端点先解析（未配置 → 不注入，省得消息带着图发出去被拒）
    let (v_model, v_pid) = {
        let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
        match cfg.vision.current() {
            Some(s) => (s.model.clone(), s.provider_id.clone()),
            None => {
                config::log_line(app, "vision: 未配置 vision 槽模型，帧图未注入");
                return None;
            }
        }
    };
    let vp = crate::find_provider(&state, &v_pid).ok()?;
    crate::ensure_plugin_ready(app, &state, &v_pid, &v_model).await.ok()?;

    let mut parts = vec![json!({
        "type": "text",
        "text": format!("（系统提示：以下是工具 {} 返回的帧图像，按时间顺序排列，供你分析）", tool_name)
    })];
    let mut n = 0usize;
    for p in image_paths {
        let pb = std::path::PathBuf::from(p);
        if !pb.to_string_lossy().replace('/', "\\").to_lowercase().starts_with(&prefix) {
            continue;
        }
        let Ok(bytes) = std::fs::read(&pb) else { continue };
        // mime 按魔数嗅探：视频帧是 JPEG，capture_screen 产 PNG（工具第二批）——
        // 标错 mime 部分严格实现会拒收
        let mime = if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
            "image/png"
        } else {
            "image/jpeg"
        };
        parts.push(json!({
            "type": "image_url",
            "image_url": { "url": format!("data:image/{};base64,{}", mime, base64::engine::general_purpose::STANDARD.encode(&bytes)) }
        }));
        n += 1;
    }
    if n == 0 {
        return None;
    }
    messages.push(json!({ "role": "user", "content": parts }));
    Some((vp.base_url, vp.api_key, v_model))
}

/// 这轮响应是否需要自动重采样（#3，§11.1）：任一调用的参数处于
/// 「修不好（Failed 且非空参）」或「写入类补全残缺（Closed 且会被拒执行）」档。
/// Failed 且空参不算——那是模型真没传参，回喂补参即可，重采也会同样不传。
pub(crate) fn needs_resample(calls: &[provider::ToolCall]) -> bool {
    calls.iter().any(|c| {
        let (_, kind) = repair_arguments(&c.arguments);
        (kind == Repair::Failed && !is_blank_args(&c.arguments))
            || (kind == Repair::Closed && is_write_like_tool(&c.name))
    })
}

fn call_parallel_safe(app: &AppHandle, route: &HashMap<String, String>, c: &provider::ToolCall, conv_id: &str) -> bool {
    match route.get(&c.name) {
        Some(pid) => !tool_needs_approval(app, pid, &c.name, Some(conv_id)),
        None => {
            tools::has_builtin(&c.name)
                && is_parallel_safe_builtin(&c.name)
                && !tool_needs_approval(app, "builtin", &c.name, Some(conv_id))
        }
    }
}

/// 并行路径的单调用执行体：**只做执行**（内置函数或插件路由），不含审批 / 去重 /
/// 参数修复门 / 熔断 / 截断——那些全部在收集阶段串行处理（`finalize_tool_result`）。
/// 只会被「并行安全」的调用用到，因此不需要 generate_* 的附件注入（它们在排除名单里）。
async fn execute_call_plain(
    app: &AppHandle,
    ctx: &tools::BuiltinCtx,
    pid: &str,
    name: &str,
    arguments: &str,
) -> (String, String, u128) {
    let call_started = std::time::Instant::now();
    let (result, final_args) = if pid.is_empty() {
        // 与串行路径同一套参数规整（见 repair_arguments）：执行侧与回传侧必须一致
        let (clean, _kind) = repair_arguments(arguments);
        let args: Json = serde_json::from_str(&clean).unwrap_or_else(|_| json!({}));
        let out = match tools::run_builtin(name, &args, ctx).await {
            Some(out) => out,
            None => format!("未知工具：{}", name),
        };
        (out, args.to_string())
    } else {
        (run_tool(app, pid, name, arguments).await, arguments.to_string())
    };
    (result, final_args, call_started.elapsed().as_millis() as u128)
}

/// 过程步骤的统一出口（P2 §10.4）：普通会话发前端事件（前端订阅后负责落库）；
/// 子会话（quiet）不发——事件不带会话 id，发了会串进父会话——改为攒进 steps，
/// 由调用方（spawn_session）随 Turn 一起落库，保证子会话事后可检视。
#[allow(clippy::too_many_arguments)]
fn record_step(
    app: &AppHandle,
    quiet: bool,
    steps: &mut Vec<crate::store::Step>,
    round: u32,
    conv_id: &str,
    turn_id: Option<&str>,
    phase: &str,
    name: &str,
    source: &str,
    extra: Json,
) {
    // 同一份 Step 构造，两条去路（#4，§11.2）：
    // quiet 子会话 → 内存收集，随 Turn 一次落库；
    // 普通会话 → 后端直写进对应轮（不逐条落盘，send_message 收尾 save_all 覆盖），
    //            事件照发仅供前端实时显示——从此不再依赖前端回写落库。
    let step = crate::store::Step {
        id: format!("{}-{}", name, phase),
        name: name.to_string(),
        source: source.to_string(),
        phase: phase.to_string(),
        ms: extra.get("ms").and_then(|v| v.as_u64()),
        args: extra.get("arguments").cloned(),
        result: extra.get("result").and_then(|v| v.as_str()).map(|s| s.to_string()),
        error: extra.get("error").and_then(|v| v.as_str()).map(|s| s.to_string()),
        // 分轮归属（§13.2）：渲染时按轮内联到对应叙述气泡之后
        round: Some(round),
    };
    if quiet {
        steps.push(step);
        return;
    }
    if let Some(tid) = turn_id {
        let state = app.state::<AppState>();
        let mut convs = state.conversations.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = convs.iter_mut().find(|x| x.id == conv_id) {
            if let Some(t) = c.turns.iter_mut().find(|x| x.id == tid) {
                t.process.steps.push(step.clone());
            }
        }
    }
    // 事件载荷带 round（§13.9）与 conversation_id（#4，多会话并发的铺路）
    let mut payload = json!({ "phase": phase, "name": name, "source": source, "round": round, "conversation_id": conv_id });
    if let (Some(dst), Some(src)) = (payload.as_object_mut(), extra.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    let _ = app.emit("step://event", payload);
}

/// 一条工具结果的**收集侧**统一处理：截断 → 循环熔断（警告注入 / 强停判定）→
/// done 事件 → 回填 messages。串行与并行两条路径共用，保证熔断语义与
/// 「过程记录 = 喂给模型的内容」只有一份实现。
///
/// 返回 `Some(终止文案)` = 熔断强停，调用方应立即带它结束整轮。
#[allow(clippy::too_many_arguments)]
fn finalize_tool_result(
    app: &AppHandle,
    messages: &mut Vec<Json>,
    loop_sig: &mut Option<String>,
    loop_repeats: &mut usize,
    id: &str,
    name: &str,
    source: &str,
    final_args: &str,
    result: String,
    ms: u128,
    round: u32,
    conv_id: &str,
    turn_id: Option<&str>,
    quiet: bool,
    quiet_steps: &mut Vec<crate::store::Step>,
) -> Option<String> {
    // 回填前截断：工具返回（尤其抓网页）可能几万字符，原样塞进 messages
    // 既挤掉真正的对话内容，也让之后每一轮的 token 用量失控。
    // 截断放在 emit 之前，过程记录与喂给模型的是同一份，不会出现"界面显示全文、
    // 模型只看到一半"的错觉。
    let mut result = truncate_tool_result(app, name, &result, tool_max_chars(app, source, name));

    // 循环熔断：签名 = 工具名 + 最终参数 + 返回结果，**三者全同**才算重复
    // （参考 Joshu `_note_repeats`：只比工具名+参数，会把"同样调用但结果在变"误判成重复）。
    // 连续 LOOP_WARN 次 → 追加警告提醒它换做法；连续 LOOP_STOP 次 → 直接终止整个循环。
    let sig = format!("{}|{}|{}", name, final_args, result);
    if loop_sig.as_deref() == Some(sig.as_str()) {
        *loop_repeats += 1;
    } else {
        *loop_sig = Some(sig);
        *loop_repeats = 1;
    }
    if *loop_repeats >= LOOP_STOP {
        let note = format!(
            "[已停止：工具 {} 的同一个调用连续 {} 次返回完全相同的结果，判定为无效重复并终止。]\n请换一种做法，或先向用户说明你卡在哪里。",
            name, *loop_repeats
        );
        config::log_line(
            app,
            &format!(
                "tools: 检测到 {} 连续 {} 次相同调用且结果一致，已强制终止循环",
                name, *loop_repeats
            ),
        );
        record_step(app, quiet, quiet_steps, round, conv_id, turn_id, "done",
            name,
            "agent",
            json!({ "result": note, "ms": 0, "loop_stopped": true }),
        );
        messages.push(json!({
            "role": "tool",
            "tool_call_id": id,
            "content": note.clone()
        }));
        return Some(note);
    }
    if *loop_repeats >= LOOP_WARN {
        result = format!(
            "{}\n\n[注意：这个完全相同的调用（{} + 同样的参数）已经连续 {} 次返回一样的结果。\n再重复它没有意义 —— 请改参数、换个工具或方法，或直接说明你卡在哪里。]",
            result, name, *loop_repeats
        );
    }

    record_step(app, quiet, quiet_steps, round, conv_id, turn_id, "done",
        name,
        "agent",
        json!({
            "arguments": final_args,
            "result": result,
            "ms": ms
        }),
    );
    messages.push(json!({
        "role": "tool",
        "tool_call_id": id,
        "content": result
    }));
    None
}

/// 执行一批 tool_calls：核心只做路由，实现在内置函数或插件 sidecar 侧。
///
/// 双路径（agent.md 待办④，2026-10-24）：
/// - 整批全部「并行安全」→ `join_all` 并发执行，**按调用顺序保序收集**；
///   典型收益：两条 `web_fetch` 各 10 秒 → 合计约 10 秒；
/// - 否则整批走下方原串行路径，审批 / 去重 / 参数修复门的顺序语义一行不变。
///
/// 两条路径的「收集侧」（截断 / 熔断 / 回填）共用 `finalize_tool_result`——
/// 熔断签名依赖顺序语义，过程记录与喂给模型的内容必须同源，不能有两份实现。
#[allow(clippy::too_many_arguments)]
async fn execute_tool_batch(
    app: &AppHandle,
    ctx: &tools::BuiltinCtx,
    // agent 步骤后端直写的轮次定位（None = quiet 子会话，走内存收集）
    turn_id: Option<&str>,
    route: &HashMap<String, String>,
    tools: &[Json],
    calls: &[provider::ToolCall],
    user_images: &[String],
    // 本轮模型输出里附带的文本：中途取消时作为「生成到哪儿了」返回给用户
    round_text: &str,
    messages: &mut Vec<Json>,
    generated_prompts: &mut Vec<String>,
    loop_sig: &mut Option<String>,
    loop_repeats: &mut usize,
    // Arc 而非裸引用（工具第二批）：并行路径给每个调用构造 BuiltinCtx 时要克隆出
    // 自己的 Arc（present_interactive 等用户期间需要感知取消）。检查点 .load 走
    // 自动解引用，用法不变。
    cancel: &std::sync::Arc<std::sync::atomic::AtomicBool>,
    // 视觉注入（§视觉注入）：产出图像的工具名集合 + 是否已注入 + 注入后的端点切换
    vision_tools: &std::collections::HashSet<String>,
    vision_injected: &mut bool,
    vision_switch: &mut Option<(String, String, String)>,
    // 本批属于第几轮（1 起）：落进 Step.round，供按轮内联渲染（§13.2）
    round: u32,
    // quiet 子会话透传（§10.4）：不发前端事件，过程步骤攒进 quiet_steps
    quiet: bool,
    quiet_steps: &mut Vec<crate::store::Step>,
) -> BatchOutcome {
    // 批内去重（§16.8）：签名 = 工具名 + 规整后参数。同批中第二次及以后的
    // 相同「可去重」调用不执行，直接回喂「重复」说明——防模型连发同调用
    // 把上下文灌爆（3×200 行）。
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut dups: std::collections::HashSet<String> = std::collections::HashSet::new();
    for c in calls {
        let sig = format!("{}|{}", c.name, sanitize_arguments(&c.arguments));
        if dedupable_tool(&c.name) && !seen.insert(sig) {
            dups.insert(c.id.clone());
        }
    }
    if calls.len() > 1 && calls.iter().all(|c| call_parallel_safe(app, route, c, ctx.conv_id.as_str())) {
        // 用户已请求停止：整批不再拉起。并行执行期间不逐个查取消——
        // 各工具自有超时上限，最长多等一个超时周期，可接受（升级方案 §5.2 的取舍）。
        if cancel.load(std::sync::atomic::Ordering::SeqCst) {
            return BatchOutcome::Early(round_text.to_string());
        }
        // start 事件只给真正执行的调用发（重复的不执行也不显示"转圈"）；
        // done 在收集阶段按调用顺序发，事件形状与串行路径一致。
        for c in calls {
            if dups.contains(&c.id) {
                continue;
            }
            record_step(app, quiet, quiet_steps, round, ctx.conv_id.as_str(), turn_id, "start", &c.name, "agent", json!({ "arguments": c.arguments }));
        }
        let exec: Vec<&provider::ToolCall> =
            calls.iter().filter(|c| !dups.contains(&c.id)).collect();
        let futs = exec.iter().map(|c| {
            let app2 = app.clone();
            let ctx2 = tools::BuiltinCtx { app: app2.clone(), conv_id: ctx.conv_id.clone(), cancel: cancel.clone(), quiet };
            let pid = route.get(&c.name).cloned().unwrap_or_default();
            let name = c.name.clone();
            let arguments = c.arguments.clone();
            async move { execute_call_plain(&app2, &ctx2, &pid, &name, &arguments).await }
        });
        let outs = join_all(futs).await;
        if cancel.load(std::sync::atomic::Ordering::SeqCst) {
            return BatchOutcome::Early(round_text.to_string());
        }
        let mut outs_it = outs.into_iter();
        for c in calls {
            if dups.contains(&c.id) {
                let note = "（与本轮此前的相同调用重复，未重复执行；结果同上。）";
                record_step(app, quiet, quiet_steps, round, ctx.conv_id.as_str(), turn_id, "done", &c.name, "agent",
                    json!({ "result": note, "ms": 0, "repeat": true }));
                messages.push(json!({ "role": "tool", "tool_call_id": c.id, "content": note }));
                continue;
            }
            let (result, final_args, ms) = outs_it.next().expect("并行结果数与执行数不匹配");
            let frames = if vision_tools.contains(c.name.as_str()) {
                parse_vision_images(&result)
            } else {
                None
            };
            let source = route.get(&c.name).map(|s| s.as_str()).unwrap_or("builtin");
            if let Some(note) = finalize_tool_result(
                app,
                messages,
                loop_sig,
                loop_repeats,
                &c.id,
                &c.name,
                source,
                &final_args,
                result,
                ms,
                round,
                ctx.conv_id.as_str(),
                turn_id,
                quiet,
                quiet_steps,
            ) {
                return BatchOutcome::Early(note);
            }
            if let Some(paths) = frames {
                let pid = route.get(&c.name).cloned().unwrap_or_default();
                if let Some(ep) =
                    inject_vision_frames(app, messages, &pid, &c.name, &paths).await
                {
                    *vision_switch = Some(ep);
                    *vision_injected = true;
                }
            }
        }
        return BatchOutcome::Done;
    }

    for c in calls {
        // 每个工具开跑前再查一次：工具可能跑几十秒，别在已请求停止后又拉起一个
        if cancel.load(std::sync::atomic::Ordering::SeqCst) {
            return BatchOutcome::Early(round_text.to_string());
        }
        // 批内重复（§16.8）：不执行，回喂说明（结果同上）
        if dups.contains(&c.id) {
            let note = "（与本轮此前的相同调用重复，未重复执行；结果同上。）";
            record_step(app, quiet, quiet_steps, round, ctx.conv_id.as_str(), turn_id, "done", &c.name, "agent",
                json!({ "result": note, "ms": 0, "repeat": true }));
            messages.push(json!({ "role": "tool", "tool_call_id": c.id, "content": note }));
            continue;
        }
        let pid = route.get(&c.name).cloned().unwrap_or_default();

        // 模型可能幻觉出不存在的工具名（本地小模型常见，例如 web_search）。
        // 这种不能假装"正在执行"——直接标注未知，并把可用工具名回喂给它纠正。
        if pid.is_empty() && !tools::has_builtin(&c.name) {
            let names: Vec<String> = tools
                .iter()
                .filter_map(|t| t["function"]["name"].as_str().map(|s| s.to_string()))
                .collect();
            let result = format!(
                "未知工具：{}。当前可用工具只有：{}。请改用这些名字，或直接回答用户的问题。",
                c.name,
                if names.is_empty() {
                    "（当前没有任何可用工具）".to_string()
                } else {
                    names.join("、")
                }
            );
            record_step(app, quiet, quiet_steps, round, ctx.conv_id.as_str(), turn_id, "done",
                &c.name,
                "agent",
                json!({ "result": result, "ms": 0, "unknown": true }),
            );
            messages.push(json!({
                "role": "tool",
                "tool_call_id": c.id,
                "content": result
            }));
            continue;
        }

        // 同一个 prompt 在一次对话里只生成一次。
        // 实测：模型看不到图片地址时会怀疑失败并重复调用，结果多出好几张图。
        if c.name == "generate_image" {
            let p = serde_json::from_str::<Json>(&c.arguments)
                .ok()
                .and_then(|v| {
                    v.get("prompt")
                        .and_then(|x| x.as_str())
                        .map(|s| s.trim().to_string())
                })
                .unwrap_or_default();
            if !p.is_empty() {
                if generated_prompts.contains(&p) {
                    let brief: String = p.chars().take(30).collect();
                    let result = format!(
                        "这个描述（{}…）刚才已经生成过图片了，请勿重复生成；直接告诉用户图片已展示即可。",
                        brief
                    );
                    record_step(app, quiet, quiet_steps, round, ctx.conv_id.as_str(), turn_id, "done",
                        &c.name,
                        "agent",
                        json!({ "result": result, "ms": 0, "repeat": true }),
                    );
                    messages.push(json!({
                        "role": "tool",
                        "tool_call_id": c.id,
                        "content": result
                    }));
                    continue;
                }
                generated_prompts.push(p);
            }
        }

        // 工具配置的来源键：内置固定 "builtin"，插件用它的 provider id
        let cfg_source: &str = if pid.is_empty() { "builtin" } else { pid.as_str() };

        // present_interactive（工具第二批）：前端卡片凭 present_id 调 resolve_interactive
        // 回话。这里生成一次，注入「start 步骤的展示参数」与「工具执行参数」两处，
        // 保证卡片与工具实体一一对应。
        let present_id = if c.name == "present_interactive" {
            Some(crate::store::new_id("p"))
        } else {
            None
        };

        // 让前端看得见：工具开始执行（否则工具跑多久界面就空白多久）
        record_step(app, quiet, quiet_steps, round, ctx.conv_id.as_str(), turn_id, "start",
            &c.name,
            "agent",
            json!({ "arguments": match &present_id {
                Some(id) => with_present_id(&c.arguments, id),
                None => c.arguments.clone(),
            } }),
        );

        // 有副作用的工具：先把入参摆给用户看，确认后才真正执行。
        // 拒绝对模型是"有意义的结果"——它会据此改口，而不是继续空转。
        if tool_needs_approval(app, cfg_source, &c.name, Some(ctx.conv_id.as_str())) {
            if !request_approval(app, cfg_source, &c.name, &c.arguments, ctx.conv_id.as_str()).await {
                let result = format!(
                    "用户拒绝执行工具 {}。请不要重试，直接告诉用户你原本想做什么、\
                     并说明需要他同意后才能继续。",
                    c.name
                );
                record_step(app, quiet, quiet_steps, round, ctx.conv_id.as_str(), turn_id, "done",
                    &c.name,
                    "agent",
                    json!({ "result": result, "ms": 0, "rejected": true }),
                );
                messages.push(json!({
                    "role": "tool",
                    "tool_call_id": c.id,
                    "content": result
                }));
                continue;
            }
        }

        let call_started = std::time::Instant::now();

        // 已确认存在：内置直接执行，插件走 sidecar 路由
        let (result, final_args) = if pid.is_empty() {
            // 参数修复分档，每档处理不同（分档逻辑见 repair_arguments）：
            //   None / Escaped → 内容可信，正常执行；
            //   Closed         → 靠补全才可用，内容多半残缺 → **写入类工具拒绝执行**；
            //   Failed         → 完全无法理解 → 报"格式错误"（绝不能谎报成"没传参数"）。
            // 「传了但坏了」与「本来就没传」必须区别对待：谎报会让模型朝错误方向
            // 重试，把一次失败放大成死循环（实测出现过连续 18 次空 {}）。
            let (clean, kind) = repair_arguments(&c.arguments);
            if kind == Repair::Failed && !is_blank_args(&c.arguments) {
                crate::config::log_line(
                    app,
                    &format!("tools: {} 的参数无法解析为 JSON 对象，已按格式错误提示", c.name),
                );
                let result = format!(
                    "调用 {} 失败：参数**格式错误** —— 这次传来的不是合法 JSON，无法理解。\n不要原样重发同样大的内容（极可能是在传输中被截断）。请改为：\n① 分多次写入：先用 write_file 写一部分，后续用 append 模式追加；\n② 若只改动文件的一小段，改用 edit_file（只传改动的那部分），不要整文件重写。\n本次收到的开头：{}",
                    c.name,
                    c.arguments.chars().take(80).collect::<String>()
                );
                record_step(app, quiet, quiet_steps, round, ctx.conv_id.as_str(), turn_id, "done", &c.name, "agent", json!({ "result": result, "ms": 0 }));
                messages.push(json!({
                    "role": "tool",
                    "tool_call_id": c.id,
                    "content": result
                }));
                continue;
            }
            if kind == Repair::Closed && is_write_like_tool(&c.name) {
                // 补全成功只说明"模型想写什么"，**不保证 content 本身完整**：
                // 照着半截内容写入会用残文件覆盖用户数据，比失败更糟 —— 必须拒绝执行。
                let got = serde_json::from_str::<Json>(&clean)
                    .ok()
                    .and_then(|v| {
                        v.as_object()
                            .map(|o| o.keys().cloned().collect::<Vec<_>>().join(", "))
                    })
                    .unwrap_or_default();
                crate::config::log_line(
                    app,
                    &format!(
                        "tools: {} 的参数靠补全才可用（内容可能残缺），已拒绝执行并提示分次写入",
                        c.name
                    ),
                );
                let result = format!(
                    "调用 {} 失败：参数**不完整** —— 这次的 arguments 是半截 JSON（多半是内容过大、在传输中被截断），补全后只收到这些字段：{}。\n**因此本次没有执行**：补全无法保证 content 完整，照着写入会用残缺内容覆盖你的文件。\n请改为：① 分多次写入（先用 write_file 写一部分，后续用 append 追加）；\n② 若只改动一小段，改用 edit_file（只传改动的那部分），不要整文件重写。",
                    c.name,
                    if got.is_empty() { "（无）".to_string() } else { got }
                );
                record_step(app, quiet, quiet_steps, round, ctx.conv_id.as_str(), turn_id, "done", &c.name, "agent", json!({ "result": result, "ms": 0 }));
                messages.push(json!({
                    "role": "tool",
                    "tool_call_id": c.id,
                    "content": result
                }));
                continue;
            }

            // 与回写进 messages 用**同一套规整**（见上方 repair_arguments）：
            // 执行侧与回传侧必须一致，否则会一边容错一边透传非法串。
            let mut args: Json = serde_json::from_str(&clean).unwrap_or_else(|_| json!({}));
            // present_interactive：执行参数带上 present_id（与 start 步骤同源，工具本体凭它登记回话通道）
            if let Some(id) = &present_id {
                if let Some(o) = args.as_object_mut() {
                    o.insert("present_id".to_string(), json!(id));
                }
            }
            // 生图/生视频工具：把本轮用户附带的真实图片注入参数。
            // 关键：模型"看见"的是内联图，手里没有可填的 URL；它填的 `first_frame`/`images`
            // 往往是**语法合法但根本无法下载**的 http URL —— 直接透传给视频服务会 400，也会让图床
            // 上传永远不触发（http 串被 resolve_reference_images 原样放行、不进图床）。
            // 因此以用户附件为准覆盖。但必须区分意图：
            //   - 模型显式声明了 first_frame/last_frame → 首尾帧(keyframe)模式，附件按首/尾帧注入；
            //   - 否则（含生成图片）→ 参考图(reference)模式，附件整体注入 `images`。
            // 之前无条件把视频附件塞进 first_frame/last_frame，导致只要上传参考图就强制走首尾帧，
            // 参考图模式形同失效。
            if (c.name == "generate_image" || c.name == "generate_video")
                && !user_images.is_empty()
            {
                // 先读模型原始意图（在改写前判定），仅视频关心首尾帧
                let keyframe_intent = c.name == "generate_video"
                    && (args
                        .get("first_frame")
                        .and_then(|v| v.as_str())
                        .map(|s| !s.trim().is_empty())
                        .unwrap_or(false)
                        || args
                            .get("last_frame")
                            .and_then(|v| v.as_str())
                            .map(|s| !s.trim().is_empty())
                            .unwrap_or(false));
                if let Some(obj) = args.as_object_mut() {
                    if c.name == "generate_video" && keyframe_intent {
                        // 首尾帧模式：首帧 = 第 1 张附件；尾帧 = 第 2 张（若有），否则清空
                        obj.insert("first_frame".to_string(), json!(user_images[0]));
                        if user_images.len() > 1 {
                            obj.insert("last_frame".to_string(), json!(user_images[1]));
                        } else {
                            obj.remove("last_frame");
                        }
                    } else {
                        // 参考图 / 生图模式：整体用附件覆盖 images（丢弃模型给的不可下载 URL）
                        obj.insert("images".to_string(), json!(user_images));
                        if c.name == "generate_video" {
                            // 明确是参考图模式，清掉可能残留的首尾帧字段
                            obj.remove("first_frame");
                            obj.remove("last_frame");
                        }
                    }
                }
                let _ = config::log_line(
                    app,
                    &format!(
                        "[agent] 用用户附件覆盖 {} 的图片参数：{} 张，模式={}（将触发图床上传）",
                        c.name,
                        user_images.len(),
                        if c.name == "generate_video" && keyframe_intent {
                            "keyframe"
                        } else {
                            "reference"
                        }
                    ),
                );
            }
            let out = match tools::run_builtin(&c.name, &args, ctx).await {
                Some(out) => out,
                None => format!("未知工具：{}", c.name),
            };
            // 把注入后的最终参数回传前端，便于在提示栏看到"图片到底有没有被注入"
            (out, args.to_string())
        } else {
            (run_tool(app, &pid, &c.name, &c.arguments).await, c.arguments.clone())
        };

        let frames = if vision_tools.contains(c.name.as_str()) {
            parse_vision_images(&result)
        } else {
            None
        };
        // 收集侧统一处理（截断 → 熔断 → done → 回填）：串行与并行两条路径共用
        // finalize_tool_result，保证熔断语义与「过程记录 = 喂给模型的内容」只有一份。
        if let Some(note) = finalize_tool_result(
            app,
            messages,
            loop_sig,
            loop_repeats,
            &c.id,
            &c.name,
            cfg_source,
            &final_args,
            result,
            call_started.elapsed().as_millis() as u128,
            round,
            ctx.conv_id.as_str(),
            turn_id,
            quiet,
            quiet_steps,
        ) {
            return BatchOutcome::Early(note);
        }
        if let Some(paths) = frames {
            if let Some(ep) = inject_vision_frames(app, messages, &pid, &c.name, &paths).await {
                *vision_switch = Some(ep);
                *vision_injected = true;
            }
        }
    }
    BatchOutcome::Done
}

pub async fn run_conversation(
    app: &AppHandle,
    conv_id: &str,
    // 当前轮 id（#4，§11.2）：agent 步骤后端直写的定位键。
    // None = 子会话（quiet 路径本来就在后端攒步骤）。
    turn_id: Option<&str>,
    base_url: &str,
    api_key: &str,
    model: &str,
    mut messages: Vec<Json>,
    // 本轮用户消息附带的真实图片（data URL / 本地路径）。模型只"看见"内联图片、没有可填的
    // URL，自行填写往往是无效字符串，导致生图/生视频工具拿去图床上传时失败。这里替它补齐。
    user_images: Vec<String>,
    // 静默子会话（P2，方案 §10.4）：非流式调用、不发任何前端事件（事件不带会话 id，
    // 发了会串进父会话的正文流与过程记录），过程步骤攒进返回值由调用方随 Turn 落库。
    quiet: bool,
    // 取消标志（工具第二批）：顶层传全局 state.cancel，子会话传自己的独立标志。
    // 「点停止 = 父子一起停」由 cancel_turn 扇出置位各子会话标志来保持（§10.5）。
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> Result<RunOutcome, String> {
    let started = std::time::Instant::now();
    let state = app.state::<AppState>();
    // 新一轮开始：清掉上一轮可能残留的取消标志。**仅顶层会话清**——
    // 子会话（quiet）启动时若也清，会把「用户刚按下的停止」抹掉（§10.5 的嵌套修复）。
    if !quiet {
        cancel.store(false, std::sync::atomic::Ordering::SeqCst);
    }
    // 子会话（quiet）攒过程步骤的地方；顶层会话不用（前端订阅事件负责落库）
    let mut quiet_steps: Vec<crate::store::Step> = Vec::new();
    // 视觉注入（§视觉注入）：vision_output 工具的帧图注入状态
    let mut vision_injected = false;
    let mut vision_stripped = false;
    let mut vision_switch: Option<(String, String, String)> = None;
    let mut vision_tools: std::collections::HashSet<String> = std::collections::HashSet::new();
    // 非生产性完成恢复（§16.15，对齐 libr stream_recovery）：空响应 / 纯思考 /
    // 宣布式文本三类，每轮内预算 2 次重试（丢弃坏响应重新请求），耗尽才落地。
    // 重试附带：宣布式 → nudge 提示 + tool_choice=required + 非流式；
    //           空/纯思考 → 纯重掷（libr 同款，无提示）。
    const NONPRODUCTIVE_MAX_RETRIES: u32 = 2;
    let mut nonproductive_retries: u32 = 0;
    let mut force_once_nonstream = false;
    let mut force_required = false;
    // 轮内服务错误自动续接（§16.17）计数
    let mut svc_retries: u32 = 0;
    // Agent 总开关 / tool_choice / 最大轮数 / 被单独停用的工具
    let (agent_on, tool_choice, max_rounds, disabled, memory_on, ws_index, want_thinking, max_out, ctx_budget, svc_retry_max) = {
        let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
        (
            cfg.agent.enabled,
            cfg.agent.tool_choice.clone(),
            cfg.agent.max_rounds.max(1),
            cfg.disabled_tools.clone(),
            cfg.agent.memory,
            cfg.workspace_index.clone(),
            // GLM 系服务要显式请求才返回思考（§13.9）；默认关，agnes 是否支持一试便知
            cfg.agent.request_thinking,
            cfg.agent.max_output_tokens,
            cfg.agent.context_budget_chars,
            cfg.agent.max_error_retries,
        )
    };

    // 收集工具：总开关关闭 → 空；否则 插件工具 ∪ 内置工具（同一份 ToolSpec），再剔除被停用的
    let (tools, route) = if agent_on {
        // 插件锁**只在这一小块里持有**：后面要 await（阶段 3 的 LLM 辅助路由），
        // 而 std::sync::MutexGuard 不是 Send，不能跨 await。
        let (mut specs, route) = {
            let host = state.plugins.lock().unwrap_or_else(|e| e.into_inner());
            let (mut specs, route) = plugin::collect_tools(&host.plugins);
            // 被禁用插件声明的工具不参与本次对话（设置页仍会列出来，见 list_tools）
            specs.retain(|s| match &s.origin {
                tools::ToolOrigin::Builtin => true,
                tools::ToolOrigin::Plugin(id) => host
                    .plugins
                    .iter()
                    .find(|p| p.manifest.id == *id)
                    .map(|p| p.manifest.enabled)
                    .unwrap_or(false),
            });
            (specs, route)
        }; // ← host 的 MutexGuard 在此释放，之后不再持有
        specs.extend(tools::builtin_tool_specs());
        specs.retain(|s| !disabled.iter().any(|d| d == &s.name));
        // 记忆开关关闭 → 不下发「检索历史对话」与「常驻记忆」两组工具。跨会话读取属隐私敏感能力，
        // 默认不给，由用户在设置里显式开启（阶段 0 边界；记忆三件套同门控，§12.2）。
        if !memory_on {
            specs.retain(|s| {
                !matches!(
                    s.name.as_str(),
                    "search_conversations"
                        | "read_conversation"
                        | "read_conversation_steps"
                        | "remember"
                        | "list_memories"
                        | "forget"
                )
            });
        } else {
            // 让模型**看工具列表时就知道自己在哪条对话**，不用先调一次检索才被告知
            // （比新增一个 get_current_conversation 工具省一次往返）。
            let cur = {
                let guard = state.conversations.lock().unwrap_or_else(|e| e.into_inner());
                guard
                    .iter()
                    .find(|x| x.id == conv_id)
                    .map(|x| (x.title.clone(), x.turns.len()))
            };
            let note = match cur {
                Some((t, n)) => {
                    let title = if t.trim().is_empty() { "未命名对话" } else { t.trim() };
                    format!(
                        "（你当前所在的会话：「{}」id={}，共 {} 轮。带上它的 id 调用本工具即可查它自己的历史）",
                        title, conv_id, n
                    )
                }
                None => format!("（你当前所在的会话 id={}）", conv_id),
            };
            for s in specs.iter_mut() {
                if matches!(
                    s.name.as_str(),
                    "search_conversations" | "read_conversation" | "read_conversation_steps"
                ) {
                    s.description.push_str(&note);
                }
            }
        }
        // **阶段 1：规则路由 —— 按意图裁剪工具集**
        // 工具越多，让模型在完整清单里自选越容易误选 / 漏调。
        // 只在粗筛命中意图时才裁（未命中 → `route_tools` 返回 None → 保持全量，
        // 宁可不裁，也不能漏掉该用的工具）。
        let user_text = messages
            .iter()
            .rev()
            .find(|m| m.get("role").and_then(|r| r.as_str()) == Some("user"))
            .and_then(|m| m.get("content"))
            .map(|c| match c {
                Json::String(s) => s.clone(),
                // 多模态消息：content 是 [{type:'text',text:..}, {type:'image_url',..}]
                Json::Array(parts) => parts
                    .iter()
                    .filter_map(|p| p.get("text").and_then(|t| t.as_str()))
                    .collect::<Vec<_>>()
                    .join(" "),
                _ => String::new(),
            })
            .unwrap_or_default();
        // 操作类判定（§16.14 修正）：动作动词命中，**或**本会话此前有过
        // agent 活动（有步骤的轮次）——「继续」这类续做消息没有动词，
        // 但会话正在干活时它就是操作任务
        // 阶段 1 规则粗筛；未命中则回落到**阶段 3 的 LLM 辅助路由**。
        // 回落只在粗筛失败时才发生，所以绝大多数消息不会多出这次调用。
        let allowed = match crate::router::route_tools(&user_text) {
            Some(a) => Some(a),
            None => route_by_llm(app, base_url, api_key, model, &user_text).await,
        };
        if let Some(allowed) = allowed {
            let before = specs.len();
            specs.retain(|s| routing_keeps(&s.origin, &s.name, &allowed));
            crate::config::log_line(
                &app,
                &format!("router: 命中意图，工具集 {} → {} 个", before, specs.len()),
            );
        }
        // 子会话（quiet）不配媒体生成（§10.4 实施取舍）：media 事件不带会话 id，
        // 会串进父会话的产出层；子任务的产出本就以文本回喂，父会话要图自己有工具。
        // present_interactive 同裁（工具第二批，D3）：静默子会话没人看卡片没人回答，
        // 阻塞等待纯属白等。
        if quiet {
            specs.retain(|s| {
                !matches!(
                    s.name.as_str(),
                    "generate_image" | "generate_video" | "present_interactive"
                )
            });
        }
        vision_tools = specs
            .iter()
            .filter(|s| s.vision_output)
            .map(|s| s.name.clone())
            .collect();
        (specs.iter().map(|s| s.to_openai()).collect(), route)
    } else {
        (Vec::new(), std::collections::HashMap::new())
    };

    // 记忆开关关闭时，模型手里没有检索工具，容易误答"我无法回忆"——
    // 但本次对话的内容本来就在上下文里。补一句提示把它引回上下文。
    if !memory_on {
        const HINT: &str = "本次对话中已经说过的内容就在上面的对话记录里，可以直接引用；\
                            不要因为没有检索工具就回答“我无法回忆/没有记录”。";
        match messages.first_mut() {
            Some(first)
                if first.get("role").and_then(|r| r.as_str()) == Some("system") =>
            {
                if let Some(obj) = first.as_object_mut() {
                    let old = obj
                        .get("content")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    obj.insert(
                        "content".to_string(),
                        Json::String(if old.is_empty() {
                            HINT.to_string()
                        } else {
                            format!("{}\n\n{}", old, HINT)
                        }),
                    );
                }
            }
            _ => messages.insert(0, Json::from(serde_json::json!({"role":"system","content":HINT}))),
        }
    }

    // 把一段提示追加进 system 消息：已有 system 就加到末尾，没有就在开头插一条。
    fn push_system_hint(messages: &mut Vec<Json>, hint: &str) {
        match messages.first_mut() {
            Some(first) if first.get("role").and_then(|r| r.as_str()) == Some("system") => {
                if let Some(obj) = first.as_object_mut() {
                    let old = obj
                        .get("content")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    obj.insert(
                        "content".to_string(),
                        Json::String(if old.is_empty() {
                            hint.to_string()
                        } else {
                            format!("{}\n\n{}", old, hint)
                        }),
                    );
                }
            }
            _ => messages.insert(0, Json::from(json!({"role": "system", "content": hint}))),
        }
    }

    // 常驻上下文：无论「主动索引」开关是否开启，都告诉模型当前工作空间是哪个。
    // 只有一行、几乎不耗 token，却能让模型回答「当前在哪个工作空间 / 工作目录是什么」——
    // 否则它没有任何渠道获知，只能答"无法获取"（glob 的返回值虽也带根目录，
    // 但模型未必想得到拿它来问路）。
    {
        let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
        let line = crate::file_io::current_workspace_line(&cfg);
        push_system_hint(&mut messages, &line);
    }

    // 工具调用规则（**软路由**）：由 `router::ROUTE_RULES` 这张表生成。
    // 阶段 0 它只是写给模型看的提示词；阶段 1 起同一张表会驱动真正的路由判断
    // （粗筛意图 → 裁剪下发给模型的工具集），规则内容不变 —— 这是能平滑过渡的关键。
    push_system_hint(&mut messages, &crate::router::routing_hint());

    // 技能清单注入（P3 渐进式披露，方案 §9.2）：agent 开着且技能库非空时，把
    // trigger + 说明的单行清单写进 system——正文不进上下文，模型要用先 read_skill。
    // agent 关闭时不注入：没有 read_skill 可调，只会误导。
    if agent_on {
        let skills = {
            let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
            crate::library::load_skills(app, &cfg).unwrap_or_default()
        };
        if let Some(hint) = skill_catalog_hint(&skills) {
            push_system_hint(&mut messages, &hint);
        }
    }

    // ── system 段的稳定/易变次序（P4 §11.4）──
    // 上面这些段在会话内基本不变，放前面；下面按易变程度递增：
    // 常驻记忆（remember 时才变）→ 计划块（每次 update_todo 都变）→ 工作空间索引
    // （文件变动即变，最易变殿后）。provider 的前缀缓存只认「跨请求字节级相同的
    // 前缀」，易变内容越靠后，能命中的前缀越长。

    // 常驻记忆注入（阶段 3.3，§12.3）：memory 开且库里有记忆时，按重要度取前 5 条
    // 拼进 system——「新开对话就知道用户偏好」的唯一通道。预算沿用阶段 0 的 ≤5 条。
    if memory_on {
        let mems = crate::db::memory_top_facts(5);
        if !mems.is_empty() {
            let lines: Vec<String> = mems.iter().map(|m| format!("- {}", m)).collect();
            push_system_hint(
                &mut messages,
                &format!(
                    "关于用户的长期记忆（稳定事实与偏好，可直接引用；\
                     用户要求忘记时用 forget，新事实用 remember）：\n{}",
                    lines.join("\n")
                ),
            );
        }
    }

    // 计划注入（P1 计划工具组）：会话里已有计划时，把当前状态写进 system——
    // build_prior 只回放第 1/3 层，工具调用记录（第 2 层）不会回流给模型，
    // 这是「计划跨轮存活」的唯一通道（方案 §8.3）。只有一段、无计划时零成本。
    {
        let guard = state.conversations.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(p) = guard.iter().find(|x| x.id == conv_id).and_then(|c| c.plan.as_ref()) {
            push_system_hint(&mut messages, &p.to_prompt_block());
        }
    }

    // 主动索引注入：把「当前激活工作空间」的有界文件树快照写进系统提示。
    // 这样模型开口前就知道自己现在在哪、仓库长什么样，而不是凭记忆沿用上一个工作空间。
    // 每次新消息都在 run_conversation 入口按当前激活工作空间重新生成，切了工作空间下一句话即生效。
    if ws_index.enabled {
        let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(snapshot) = crate::file_io::workspace_index(
            &cfg,
            ws_index.max_entries as usize,
            ws_index.max_depth as usize,
        ) {
            const WS_HINT: &str =
                "以下是当前工作空间的结构快照（主动注入，供你定位文件 / 判断范围）：\
                 快照里已列出、路径明确的文件可直接读取，不必再调 glob；\
                 若目标不在快照中或你不确定确切路径，请先用 glob 定位，不要凭印象拼路径。";
            push_system_hint(&mut messages, &format!("{}\n{}", WS_HINT, snapshot));
        }
    }

    // 内置工具上下文（工具按需从 AppState 取会话 / 配置 / 插件）
    let ctx = tools::BuiltinCtx {
        app: app.clone(),
        conv_id: conv_id.to_string(),
        cancel: cancel.clone(),
        quiet,
    };

    // 本次对话里已经生成过图片的描述：即使模型怀疑没成功，也不重复出图
    let mut generated_prompts: Vec<String> = Vec::new();

    // 跨多轮 agent 循环累加 token 用量，最后一次 emit 给前端
    let mut total_usage = provider::Usage::default();
    // 循环熔断：跨轮次追踪「同一工具 + 同一参数 + 同一结果」的重复次数。
    // max_rounds 只管"一共跑几轮"，挡不住"每轮都做同一件没用的事"（见 LOOP_STOP 说明）。
    let mut loop_sig: Option<String> = None;
    let mut loop_repeats: usize = 0;
    // 坏参数自动重采样（#3，§11.1，对标 libr stream_recovery 的 BadToolArgs）：
    // 参数损坏的响应整轮丢弃重请求，不消耗 max_rounds、不进上下文。
    // 预算对齐 libr：每次事故最多 2 次、整个对话事故上限 3 次，超过回落错误回喂。
    const RESAMPLE_MAX_PER_INCIDENT: u32 = 2;
    const RESAMPLE_INCIDENT_CAP: u32 = 3;
    let mut incidents: u32 = 0;

    let mut rounds: Vec<RoundNote> = Vec::new();
    // 续做注入（§16.16）：用户说「继续」时，把上轮断点状态注入——
    // 工具层的进度数据（步骤/便签/读位置）不会经 build_prior 回流，
    // 这是「接着做而不是重跑」的关键
    {
        let last_user = messages
            .iter()
            .rev()
            .find(|m| m.get("role").and_then(|r| r.as_str()) == Some("user"))
            .and_then(|m| m.get("content"))
            .and_then(|c| c.as_str())
            .map(|s| s.to_string());
        if let Some(text) = last_user {
            if is_continuation(&text) {
                if let Some(d) = build_progress_digest(app, conv_id, turn_id.unwrap_or("")) {
                    messages.push(json!({
                        "role": "user",
                        "content": format!("（系统提示：{}）", d)
                    }));
                }
            }
        }
    }
    for round in 1..=max_rounds {
        // 轮内预检压缩（§16.11）：每轮请求前估算在途消息，超预算就地压缩再继续
        if let Some(new_msgs) = maybe_compact_turn(
            app,
            &messages,
            ctx_budget,
            base_url,
            api_key,
            model,
            quiet,
            round,
            conv_id,
            turn_id,
            &mut quiet_steps,
        )
        .await
        {
            messages = new_msgs;
        }
        let mut attempt: u32 = 0;
        // 子会话（quiet）走非流式：不 emit chunk（事件不带会话 id，发了会串进父会话的
        // 正文流，§10.4），也绕开流式重组 function calling 的已知不稳（存疑问题清单②）。
        // 无 usage 回传，子会话用量不计入 total_usage——与收尾总结轮同款取舍。
        // 当前生效端点（§视觉注入）：帧图注入后切 vision 槽，供本轮剩余请求使用
        let mut cur_base = base_url.to_string();
        let mut cur_api = api_key.to_string();
        let mut cur_model = model.to_string();
        let (text, calls, u, thinking) = 'request: loop {
            // 恢复请求的工具选择覆盖（§16.15）：宣布式重采强制 required——
            // API 级保证响应必含工具调用，不再依赖模型自觉
            let tc: &str = if force_required { "required" } else { &tool_choice };
            let r = if quiet || force_once_nonstream {
                if force_once_nonstream && !quiet {
                    config::log_line(app, "agent: 恢复补跑使用非流式请求");
                }
                force_once_nonstream = false;
                force_required = false;
                let (t, c) = match provider::chat_once_with_tools(
                    &cur_base,
                    &cur_api,
                    &cur_model,
                    messages.clone(),
                    &tools,
                    tc,
                )
                .await
                {
                    Ok(v) => v,
                    Err(e) => {
                        // 注入的图像被当前模型拒绝（400）：剥掉图像消息重试一次（§视觉注入降级）
                        if vision_injected && !vision_stripped && e.starts_with("服务返回 4") {
                            messages.retain(|m| !is_injected_vision_msg(m));
                            vision_injected = false;
                            vision_stripped = true;
                            config::log_line(app, "vision: 请求被拒（疑似模型不吃图），已剥离图像消息重试");
                            continue 'request;
                        }
                        // 服务错误轮级续接（§16.17）：上下文原封不动重发请求，
                        // 任务从断点接着跑——不需要用户手动发「继续」
                        if !is_retryable_service_error(&e) || svc_retries >= svc_retry_max {
                            return Err(e);
                        }
                        svc_retries += 1;
                        let wait = 5u64 * (1 << (svc_retries - 1).min(3));
                        let msg = format!(
                            "服务错误，{} 秒后自动续接（第 {}/{} 次）：{}",
                            wait,
                            svc_retries,
                            svc_retry_max,
                            e.chars().take(60).collect::<String>()
                        );
                        config::log_line(app, &format!("agent: {}", msg));
                        record_step(
                            app,
                            quiet,
                            &mut quiet_steps,
                            round,
                            conv_id,
                            turn_id,
                            "error",
                            "retry",
                            "agent",
                            json!({ "error": msg, "ms": 0, "svc_retry": svc_retries }),
                        );
                        tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
                        continue 'request;
                    }
                };
                // 非流式拿不到思考增量——子会话的思考不落库（可接受的取舍，§13.4）
                (t, c, provider::Usage::default(), String::new())
            } else {
                let r = match provider::stream_chat_with_tools(
                    app,
                    &cur_base,
                    &cur_api,
                    &cur_model,
                    messages.clone(),
                    &tools,
                    tc,
                    cancel.clone(),
                    want_thinking,
                    max_out,
                )
                .await
                {
                    Ok(v) => v,
                    Err(e) => {
                        if vision_injected && !vision_stripped && e.starts_with("服务返回 4") {
                            messages.retain(|m| !is_injected_vision_msg(m));
                            vision_injected = false;
                            vision_stripped = true;
                            config::log_line(app, "vision: 请求被拒（疑似模型不吃图），已剥离图像消息重试");
                            continue 'request;
                        }
                        if !is_retryable_service_error(&e) || svc_retries >= svc_retry_max {
                            return Err(e);
                        }
                        svc_retries += 1;
                        let wait = 5u64 * (1 << (svc_retries - 1).min(3));
                        let msg = format!(
                            "服务错误，{} 秒后自动续接（第 {}/{} 次）：{}",
                            wait,
                            svc_retries,
                            svc_retry_max,
                            e.chars().take(60).collect::<String>()
                        );
                        config::log_line(app, &format!("agent: {}", msg));
                        record_step(
                            app,
                            quiet,
                            &mut quiet_steps,
                            round,
                            conv_id,
                            turn_id,
                            "error",
                            "retry",
                            "agent",
                            json!({ "error": msg, "ms": 0, "svc_retry": svc_retries }),
                        );
                        tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
                        continue 'request;
                    }
                };
                force_required = false;
                r
            };
            if !needs_resample(&r.1)
                || attempt >= RESAMPLE_MAX_PER_INCIDENT
                || incidents >= RESAMPLE_INCIDENT_CAP
            {
                break r;
            }
            attempt += 1;
            incidents += 1;
            config::log_line(
                app,
                &format!(
                    "agent: 第 {} 轮工具参数损坏，自动重采样（本事故第 {} 次，事故累计 {}/{}）",
                    round, attempt, incidents, RESAMPLE_INCIDENT_CAP
                ),
            );
            // 丢弃损坏响应（assistant 消息不进上下文），追加轻提示后同轮重请求
            messages.push(json!({
                "role": "user",
                "content": "（系统提示：你上一次的工具调用参数在传输中损坏，已被丢弃。请重新发起调用；写入大内容时分多次小段。）"
            }));
        };
        total_usage = total_usage.saturating_add(u);
        // 归一（§13.10）：思考阶段服务端会发空白 content 心跳包，累积在 text 头部
        // （表现为气泡「像输出回车一样拉长」）——封口/落库前统一 trim 掉
        let text = text.trim().to_string();
        let thinking = thinking.trim().to_string();

        // 用户点了「停止」：不再往下跑（也不再执行工具），但**已生成的内容照常返回** ——
        // 调用方会按正常 Ok 收尾落库，于是用户看得到"生成到哪儿了"。
        // 子会话读自己的独立标志；顶层读全局标志，全局被置位时 cancel_turn 已
        // 扇出到各子会话标志，「父子一起停」照旧（§10.5）。
        if cancel.load(std::sync::atomic::Ordering::SeqCst) {
            total_usage.elapsed_ms = started.elapsed().as_millis() as u64;
            return Ok(RunOutcome {
                final_text: text,
                final_thinking: thinking,
                usage: total_usage,
                steps: quiet_steps,
                rounds,
            });
        }

        // 模型没要求工具：本轮就是最终答复
        if calls.is_empty() {
            // 非生产性完成恢复（§16.15，对齐 libr NonProductiveCompletion）：
            // 空响应 / 纯思考完成 / 宣布式文本（操作类任务说了不做）三类，
            // 预算 2 次：丢弃坏响应重新请求，耗尽才落地为最终答复。
            let empty_text = text.trim().is_empty();
            let empty_think = thinking.trim().is_empty();
            // §16.18 撤回「宣布式」分支：有文本的答复一律是合法最终答复，
            // 绝不重采——libr 同款原则（libr 只重采纯思考/空响应，不重采文本）。
            let reason: Option<&str> = if empty_text && empty_think {
                Some("empty")
            } else if empty_text {
                Some("thinking-only")
            } else {
                None
            };
            if let Some(kind) = reason {
                if nonproductive_retries < NONPRODUCTIVE_MAX_RETRIES {
                    nonproductive_retries += 1;
                    force_once_nonstream = true;
                    config::log_line(
                        app,
                        &format!(
                            "agent: 第 {} 轮非生产性完成（{}），重采 {}/{}",
                            round, kind, nonproductive_retries, NONPRODUCTIVE_MAX_RETRIES
                        ),
                    );
                    // 纯重掷（libr 同款）：丢弃坏响应原样重发，不加提示词
                    continue;
                }
                // 预算耗尽：空/纯思考落地为可见文本（不再空白回复）
                if empty_text && !quiet {
                    let fallback = if empty_think {
                        "（模型本轮未产出有效内容，请重试或换个说法。）".to_string()
                    } else {
                        format!("（模型本轮只输出了思考没有结论。）\n{}", thinking.trim())
                    };
                    config::log_line(app, "agent: 非生产性重试耗尽，落地兜底文本");
                    total_usage.elapsed_ms = started.elapsed().as_millis() as u64;
                    return Ok(RunOutcome {
                        final_text: fallback,
                        final_thinking: String::new(),
                        usage: total_usage,
                        steps: quiet_steps,
                        rounds,
                    });
                }
            }
            total_usage.elapsed_ms = started.elapsed().as_millis() as u64;
            if !quiet {
                let _ = app.emit(
                    "chat://usage",
                    json!({
                        "prompt_tokens": total_usage.prompt_tokens,
                        "completion_tokens": total_usage.completion_tokens,
                        "total_tokens": total_usage.total_tokens,
                        "elapsed_ms": total_usage.elapsed_ms
                    }),
                );
            }
            return Ok(RunOutcome {
                final_text: text,
                final_thinking: thinking,
                usage: total_usage,
                steps: quiet_steps,
                rounds,
            });
        }

        // 分轮封口（§13.4）：非最终轮的叙述收进 rounds（空叙述不留空气泡），
        // 并给前端发「封口信号」——它把本地累积的 thinking+text 封成一条 Out。
        if !text.trim().is_empty() || !thinking.trim().is_empty() {
            rounds.push(RoundNote {
                round,
                thinking: if thinking.trim().is_empty() { None } else { Some(thinking.clone()) },
                text: text.clone(),
            });
        }
        if !quiet {
            let _ = app.emit("chat://round", json!({ "round": round }));
        }
        // 诊断（§13.9）：服务到底回不回思考，日志里一看便知——
        // 请求了却始终 0 字符 = 服务不支持 / 参数没生效
        if want_thinking {
            config::log_line(
                app,
                &format!(
                    "agent: 第 {} 轮思考内容 {} 字符（已开启 request_thinking）",
                    round,
                    thinking.chars().count()
                ),
            );
        }

        // 视觉注入后的端点切换（§视觉注入）：帧图已在上下文里，
        // 后续轮次（含总结）由 vision 槽模型继续
        if let Some((b, a, m)) = vision_switch.take() {
            cur_base = b;
            cur_api = a;
            cur_model = m;
        }

        // 模型给出的 arguments 偶发非法（空串 / 截断 / 未转义），先规整并留痕：
        // 否则下一轮请求会被 provider 以「arguments must be valid JSON」400 拒绝。
        for c in &calls {
            let clean = sanitize_arguments(&c.arguments);
            if clean != c.arguments {
                crate::config::log_line(
                    &app,
                    &format!(
                        "tools: {} 的 arguments 不是合法 JSON 对象，已规整为 {{}}（原文前 80 字符：{}）",
                        c.name,
                        c.arguments.chars().take(80).collect::<String>()
                    ),
                );
            }
        }
        // 把 assistant 的 tool_calls 回写（OpenAI 要求 tool 结果必须配对到 tool_call_id）
        let assistant_tool_calls: Vec<Json> = calls
            .iter()
            .map(|c| {
                json!({
                    "id": c.id,
                    "type": "function",
                    // 规整后再回写：非法 JSON 会让下一轮请求被 provider 400 拒绝
                    "function": { "name": c.name, "arguments": sanitize_arguments(&c.arguments) }
                })
            })
            .collect();
        messages.push(json!({
            "role": "assistant",
            "content": text,
            "tool_calls": assistant_tool_calls
        }));

        // 依次执行本批工具调用（核心只做路由，实现在内置函数或插件 sidecar 侧）：
        // execute_tool_batch 内部按「并行安全」整批判定选择并发或串行路径（agent.md 待办④）
        if let BatchOutcome::Early(text) = execute_tool_batch(
            app,
            &ctx,
            turn_id,
            &route,
            &tools,
            &calls,
            &user_images,
            &text,
            &mut messages,
            &mut generated_prompts,
            &mut loop_sig,
            &mut loop_repeats,
            &cancel,
            &vision_tools,
            &mut vision_injected,
            &mut vision_switch,
            round,
            quiet,
            &mut quiet_steps,
        )
        .await
        {
            total_usage.elapsed_ms = started.elapsed().as_millis() as u64;
            return Ok(RunOutcome {
                final_text: text,
                final_thinking: String::new(),
                usage: total_usage,
                steps: quiet_steps,
                rounds,
            });
        }
    }

    // ── 跑满 max_rounds 的收尾（agent.md 待办⑫，2026-10-24 修复）──
    // 能走到循环出口，唯一路径是末轮模型仍在输出 tool_calls（否则早在 calls.is_empty()
    // 处返回），而带 tool_calls 的 assistant 消息 content 通常为空——直接返回就是
    // 「空白回复」（真机观测过的现象）。补一轮收尾总结：不带 tools（等价
    // tool_choice=none，机制上杜绝「收尾轮又要工具」），让模型基于已完成的工具结果
    // 向用户交代进展；失败或空回复则用合成文案兜底——任何路径都有文字收尾。
    // 取舍见《Agent框架升级方案_对标libr-agent.md》§5.1（收尾轮用量不计入 total_usage）。
    messages.push(json!({
        "role": "user",
        "content": "（系统提示：本轮已达到工具调用次数上限，不再执行任何工具。\
                    请基于以上全部工具调用结果，向用户总结：已完成的工作、得出的结论、尚未完成的部分。）"
    }));
    // 收尾轮也解析思考（§13.11）：非流式响应同样带 reasoning_content，
    // 此前直接丢掉——表现为「最后总结那次的思考没显示」
    let (final_text, wrap_thinking) = match provider::chat_once_ex(base_url, api_key, model, messages).await {
        Ok((s, th)) if !s.trim().is_empty() => (s, th),
        Ok(_) | Err(_) => {
            config::log_line(
                app,
                &format!("agent: 跑满 {} 轮且收尾总结失败或为空，使用兜底文案", max_rounds),
            );
            (max_rounds_notice(max_rounds), String::new())
        }
    };
    total_usage.elapsed_ms = started.elapsed().as_millis() as u64;
    if !quiet {
        let _ = app.emit(
            "chat://usage",
            json!({
                "prompt_tokens": total_usage.prompt_tokens,
                "completion_tokens": total_usage.completion_tokens,
                "total_tokens": total_usage.total_tokens,
                "elapsed_ms": total_usage.elapsed_ms
            }),
        );
    }
    Ok(RunOutcome {
        final_text,
        final_thinking: wrap_thinking,
        usage: total_usage,
        steps: quiet_steps,
        rounds,
    })
}

/// 在独立任务里跑一个静默子会话循环，经 oneshot 回传结果（P2 §10.3）。
///
/// 必须单独成函数、不能在 spawn_session 里内联 async 块：递归环
/// （run_conversation → run_builtin → spawn_session → run_conversation）的**类型侧**
/// 靠这个边界彻底切断——内联块的类型仍会出现在 spawn_session 的 future 里，
/// 触发 E0391（opaque 类型循环）。行为侧的环则被 oneshot 通道打断。
pub(crate) fn spawn_conversation_task(
    app: AppHandle,
    conv_id: String,
    base_url: String,
    api_key: String,
    model: String,
    messages: Vec<Json>,
    // 这个子会话自己的取消标志（工具第二批）：由调用方创建并登记进 SpawnEntry，
    // stop_session 与 cancel_turn 扇出都会置位它
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> tokio::sync::oneshot::Receiver<Result<RunOutcome, String>> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    tauri::async_runtime::spawn(async move {
        let r = run_conversation(
            &app,
            &conv_id,
            None,
            &base_url,
            &api_key,
            &model,
            messages,
            Vec::new(),
            true,
            cancel,
        )
        .await;
        let _ = tx.send(r);
    });
    rx
}

/// 调用某个插件 sidecar 的某个工具：POST {base_url}/tools/{name}，
/// body 为 { "arguments": <模型给的参数对象> }，返回其中的 content 字段。
///
/// 两点关键修正（阶段 0）：
/// - 参数先 `serde_json` 解析再序列化，不再用字符串拼接（模型偶尔给空串/非法串，拼接会造出坏请求体）；
/// - 显式超时，sidecar 挂起时不能无限等待，否则整轮对话卡死且无法取消。
pub async fn run_tool(
    app: &AppHandle,
    provider_id: &str,
    name: &str,
    arguments: &str,
) -> String {
    // 参数解析失败时退化成 null，保证请求体始终是合法 JSON
    let args: Json = serde_json::from_str(arguments).unwrap_or(Json::Null);
    let state = app.state::<AppState>();
    // 取该插件在能力槽里配置的模型（工具型插件可能为空，不影响启动）
    let model = {
        let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
        cfg.model_for(provider_id)
    };
    if let Err(e) = ensure_plugin_ready(app, &state, provider_id, &model).await {
        return format!("工具执行失败（插件未就绪）：{}", e);
    }
    // 地址由 plugin::base_url_of 统一生成，不再在这里手拼（以前散落多处，格式一改就漏）
    let base_url = {
        let host = state.plugins.lock().unwrap_or_else(|e| e.into_inner());
        let p = match host.find_by_provider_id(provider_id) {
            Some(p) => p,
            None => return format!("找不到插件 {}", provider_id),
        };
        let port = p.manifest.runtime.as_ref().map(|r| r.port).unwrap_or(0);
        plugin::base_url_of(port)
    };
    let url = format!("{}/tools/{}", base_url, name);
    // 超时从该工具的运行参数读（设置页可调）。缺省 30 秒——保持与原来一致，
    // 插件不声明运行参数时行为不变。
    let limits = {
        let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
        cfg.tool_limits(&config::tool_key(provider_id, name))
    };
    let mut b = reqwest::Client::builder().connect_timeout(std::time::Duration::from_secs(
        limits.connect.max(1),
    ));
    // 插件工具历来是 30 秒硬上限；用户没设就保持这个默认，不能因为配置了就变成"不限"
    b = b.timeout(std::time::Duration::from_secs(limits.timeout.unwrap_or(30)));
    // 显式超时（默认 Client 无超时，会永久等待）
    let client = match b.build() {
        Ok(c) => c,
        Err(e) => return format!("工具请求失败：{}", e),
    };
    // 重试由核心统一做：插件侧无状态，重试它就是安全的
    let mut last_err = String::new();
    for attempt in 0..=limits.retries {
        if attempt > 0 {
            config::log_line(app, &format!("工具 {} 第 {} 次重试", name, attempt));
        }
        match client
            .post(&url)
            .json(&json!({ "arguments": args }))
            .send()
            .await
        {
            Ok(r) => match r.json::<Json>().await {
                Ok(v) => {
                    return v
                        .get("content")
                        .and_then(|x| x.as_str())
                        .unwrap_or("（工具无返回）")
                        .to_string()
                }
                Err(_) => last_err = "（工具返回无法解析）".to_string(),
            },
            Err(e) => last_err = format!("工具请求失败：{}", e),
        }
    }
    last_err
}

/// 一个可用工具（内置或插件），供设置页「工具」模块展示与单独开关
#[derive(Debug, Clone, serde::Serialize)]
pub struct ToolInfo {
    /// 工具名（模型在 tool_calls 里返回的 function.name）
    pub name: String,
    /// 给模型看的说明
    pub description: String,
    /// 参数 JSON Schema
    pub parameters: Json,
    /// 来源标识：`builtin` 或 `plugin:<id>`
    pub source: String,
    /// 来源展示名（"内置" 或插件名）
    pub source_name: String,
    /// 来源插件是否已启用（内置恒为 true）
    pub plugin_enabled: bool,
    /// 是否被用户单独停用
    pub disabled: bool,
    /// 实际是否生效：Agent 总开关 && 插件启用 && 未单独停用
    pub active: bool,
    /// 唯一键 `<source>/<name>`：运行参数按它存，避免插件工具与内置工具撞名
    pub key: String,
    /// 运行参数声明（核心兜底字段 + 插件自己的声明）
    pub config_ui: Vec<plugin::UiField>,
    /// 运行参数当前值；未设置过的字段不出现（前端按 config_ui 的 placeholder 显示默认）
    pub config: HashMap<String, Json>,
}

/// 核心兜底的运行参数字段：不管插件有没有声明，每个工具都至少有这些可调。
/// 超时必须在这里保证——否则插件不声明的话，用户就没法改那个写死的 30 秒。
pub fn core_tool_fields() -> Vec<plugin::UiField> {
    vec![
        plugin::UiField {
            key: "timeout_secs".to_string(),
            label: "超时（秒）".to_string(),
            r#type: "number".to_string(),
            placeholder: "0".to_string(),
            hint: "单次调用的总上限（连接+等待+读响应）。留空或 0 = 不限：插件工具沿用 30 秒，内置工具（生图/生视频）沿用不限。".to_string(),
            capability: None,
            value_from: None,
            options: Vec::new(),
        },
        plugin::UiField {
            key: "connect_timeout_secs".to_string(),
            label: "连接超时（秒）".to_string(),
            r#type: "number".to_string(),
            placeholder: "10".to_string(),
            hint: "独立于总超时：服务连不上时快速失败，而不是干等到总超时。".to_string(),
            capability: None,
            value_from: None,
            options: Vec::new(),
        },
        plugin::UiField {
            key: "retries".to_string(),
            label: "失败重试次数".to_string(),
            r#type: "number".to_string(),
            placeholder: "0".to_string(),
            hint: "调用失败后自动重试几次（最多 10）。".to_string(),
            capability: None,
            value_from: None,
            options: Vec::new(),
        },
        plugin::UiField {
            key: "max_result_chars".to_string(),
            label: "结果上限（字符）".to_string(),
            r#type: "number".to_string(),
            placeholder: "12000".to_string(),
            hint: "回填给模型的最大字符数，超出部分截断（保留头尾并标注）。0 = 不限。\
                  工具返回（尤其抓网页）动辄几万字符，原样塞进上下文会挤掉真正的对话内容、\
                  并让后续每轮的 token 用量失控。".to_string(),
            capability: None,
            value_from: None,
            options: Vec::new(),
        },
        plugin::UiField {
            key: "require_approval".to_string(),
            label: "调用前征求确认".to_string(),
            r#type: "bool".to_string(),
            placeholder: String::new(),
            hint: "有副作用的工具（会访问外网、会读写文件）建议开启：\
                  模型要调用时先弹窗给你看入参，确认后才真正执行；\
                  没响应或超时一律按「拒绝」处理。".to_string(),
            capability: None,
            value_from: None,
            options: Vec::new(),
        },
    ]
}

/// 工具结果回填给模型的默认字符上限（未逐工具配置时用这个）。
///
/// 定在 12000 的依据：联网插件自身已在 4000 字符处截断，正常调用碰不到这条线；
/// 它是给"插件没做截断 / 抓到异常巨大的页面"这类情况兜底的。
/// 想要完整内容就把它设为 0（不限）。
pub const DEFAULT_MAX_RESULT_CHARS: usize = 12000;

/// 读某个工具的逐项配置（核心不认识具体字段，按 key 取原始 JSON 即可）。
pub(crate) fn tool_cfg_value(app: &AppHandle, source: &str, name: &str, key: &str) -> Option<serde_json::Value> {
    let state = app.state::<AppState>();
    let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
    cfg.tool_cfg
        .get(&config::tool_key(source, name))
        .and_then(|m| m.get(key))
        .cloned()
}

/// 这些内置工具默认需要"调用前征求确认"。
/// - `read_file` / `read_clipboard`：涉及本地文件与剪贴板，可能含隐私；
/// - `write_file` / `edit_file`：**有副作用**（会改动磁盘上的文件），一律强制确认。
/// 配置显式指定时以配置为准（见 `tool_needs_approval`）。
pub(crate) fn default_requires_approval(name: &str) -> bool {
    // capture_screen（工具第二批，D4）：读屏是隐私敏感能力，与 run_command 同级
    matches!(
        name,
        "read_file" | "read_clipboard" | "write_file" | "edit_file" | "run_command" | "capture_screen"
    )
}

/// 该工具是否需要"调用前征求确认"。
pub(crate) fn tool_needs_approval(app: &AppHandle, source: &str, name: &str, conv_id: Option<&str>) -> bool {
    // 会话级放行（会话级工具放行设计）：该会话树已放行此工具 → 不再询问。
    // 放行是弹窗里更晚的用户决定，优先于设置页的逐工具确认开关。
    if let Some(conv) = conv_id {
        let state = app.state::<AppState>();
        let root = root_conv_id(&state, conv);
        let granted = state
            .conv_tool_grants
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&root)
            .map(|set| set.contains(&format!("{source}/{name}")))
            .unwrap_or(false);
        if granted {
            return false;
        }
    }
    // 配置显式指定时以配置为准（设置页可逐工具开关）
    if let Some(b) = tool_cfg_value(app, source, name, "require_approval").and_then(|v| v.as_bool()) {
        return b;
    }
    default_requires_approval(name)
}

/// 该工具结果允许回填的最大字符数（0 = 不限）。
pub(crate) fn tool_max_chars(app: &AppHandle, source: &str, name: &str) -> usize {
    match tool_cfg_value(app, source, name, "max_result_chars").and_then(|v| v.as_u64()) {
        Some(v) => v as usize,
        None => DEFAULT_MAX_RESULT_CHARS,
    }
}

/// 截断工具结果：**保留头尾**并明确告知被截了多少。
///
/// 只留头部会让模型以为内容就这些（尤其列表/长文，结论常常在末尾）；
/// 直接丢掉又不告诉它，它会按"返回很短"去理解。所以必须留尾 + 显式标注。
pub(crate) fn truncate_tool_result(app: &AppHandle, tool_name: &str, s: &str, max: usize) -> String {
    if max == 0 {
        return s.to_string();
    }
    let n = s.chars().count();
    if n <= max {
        return s.to_string();
    }

    // 外溢到文件（对标 libr spillover，§15）：完整内容写 tool-results/，
    // 回喂前 8000 字符预览 + 路径——中间内容不再静默丢失
    let state = app.state::<AppState>();
    let dir = {
        let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
        crate::db::data_dir(app, &cfg).join("tool-results")
    };
    let _ = std::fs::create_dir_all(&dir);
    let safe: String = tool_name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' { c } else { '_' })
        .collect();
    let fname = format!("{}-{}.txt", safe, crate::store::now_ms());
    let fpath = dir.join(&fname);
    if let Err(e) = std::fs::write(&fpath, s) {
        // 写不进去退回老截断——spillover 是优化不是硬依赖
        crate::config::log_line(app, &format!("spillover: 写入失败（{}），退回截断", e));
        let head = max * 7 / 10;
        let tail = max - head;
        let h: String = s.chars().take(head).collect();
        let t: String = s.chars().skip(n - tail).collect();
        return format!(
            "{h}\n\n…（结果过长已截断：原文 {n} 字符，保留前 {head} 与后 {tail} 字符；需要完整内容请缩小范围）…\n\n{t}"
        );
    }
    crate::config::log_line(
        app,
        &format!("spillover: {} 的结果（{} 字符）已完整保存到 {:?}", tool_name, n, fpath),
    );

    // 回喂：前 8000 字符预览 + 外溢说明 + 相对路径（read_file 可直达）
    const PREVIEW: usize = 8000;
    let preview: String = s.chars().take(PREVIEW).collect();
    let rel = format!("tool-results/{}", fname);
    format!(
        "{preview}\n\n…（结果共 {n} 字符，超出上限 {max}。**完整内容已保存到：{rel}**——需要看后面部分时，用 read_file 读这个路径并按行号分页。）"
    )
}

/// 征求一次工具执行许可：发事件给前端，等它回话。
///
/// **默认安全**：前端没响应、弹窗被关掉、或超过 120 秒，一律返回 false（拒绝执行）。
/// 审批请求用一次性通道配对，id 唯一，不会串到别的调用上。
/// 审批注册表条目（会话级放行改造）：回话时需要知道放行记到哪个会话树根、
/// 哪个工具（source/name）。
pub struct ApprovalPending {
    pub tx: tokio::sync::oneshot::Sender<bool>,
    pub source: String,
    pub name: String,
    pub root_conv: String,
}

/// 沿 parent_id 链上溯到会话树根（会话级放行按根记存——D4 子会话继承）。
pub(crate) fn root_conv_id(state: &AppState, conv_id: &str) -> String {
    let mut cur = conv_id.to_string();
    for _ in 0..8 {
        let parent = {
            let convs = state.conversations.lock().unwrap_or_else(|e| e.into_inner());
            convs
                .iter()
                .find(|x| x.id == cur)
                .and_then(|c| c.parent_id.clone())
        };
        match parent {
            Some(p) if !p.is_empty() => cur = p,
            _ => break,
        }
    }
    cur
}

pub(crate) async fn request_approval(
    app: &AppHandle,
    source: &str,
    name: &str,
    arguments: &str,
    conv_id: &str,
) -> bool {
    let (id, rx) = {
        let state = app.state::<AppState>();
        let root = root_conv_id(&state, conv_id);
        let mut seq = state.approval_seq.lock().unwrap_or_else(|e| e.into_inner());
        *seq += 1;
        let id = format!("appr-{}", *seq);
        let (tx, rx) = tokio::sync::oneshot::channel();
        state
            .approvals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                id.clone(),
                ApprovalPending {
                    tx,
                    source: source.to_string(),
                    name: name.to_string(),
                    root_conv: root,
                },
            );
        (id, rx)
    };
    let _ = app.emit(
        "tool://approve",
        json!({ "id": id, "name": name, "arguments": arguments }),
    );
    let ok = match tokio::time::timeout(std::time::Duration::from_secs(120), rx).await {
        Ok(Ok(true)) => true,
        _ => false,
    };
    // 超时/通道关闭时也要把残留请求清掉，免得前端再回话时找不到人
    app.state::<AppState>().approvals.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 并行白名单必须「恰好」是纯读集合：副作用 / 共享态 / 未知名一个都不许进
    #[test]
    fn parallel_safe_builtin_whitelist() {
        for name in [
            "get_datetime",
            "calculator",
            "search_conversations",
            "read_conversation",
            "read_conversation_steps",
            "read_file",
            "read_clipboard",
            "glob",
            "search_content",
            "spawn_session",
            "think",
            "scratch_list",
        ] {
            assert!(is_parallel_safe_builtin(name), "{} 应在并行白名单", name);
        }
        // write/edit 有副作用；generate_* 有去重共享态与媒体事件顺序；
        // upload_image 是系统内部工具；web_search 是插件工具名；空串是幻觉边界
        for name in [
            "write_file",
            "edit_file",
            "generate_image",
            "generate_video",
            "upload_image",
            "web_search",
            "",
            "scratch_write",
            "scratch_clear",
            "run_command",
        ] {
            assert!(!is_parallel_safe_builtin(name), "{} 不应在并行白名单", name);
        }
    }

    /// 工具第二批（D1）：Stopped 是独立状态档，徽章标签必须与 done/failed 区分——
    /// 前端靠这个字符串渲染灰色「已停止」，混用会误导用户。
    #[test]
    fn spawn_status_stopped_has_own_label() {
        assert_eq!(SpawnStatus::Stopped.label(), "stopped");
        assert_eq!(SpawnStatus::Running.label(), "running");
        assert_eq!(SpawnStatus::Done(String::new()).label(), "done");
        assert_eq!(SpawnStatus::Failed(String::new()).label(), "failed");
    }

    /// 兜底文案必须能回答两件事：为什么停了、还能怎么办（agent.md 待办⑫）
    #[test]
    fn max_rounds_notice_is_actionable() {
        let n = max_rounds_notice(16u32);
        assert!(n.contains("16"), "要写明轮数上限：{n}");
        assert!(n.contains("继续提问"), "要给出可继续的指引：{n}");
        assert!(n.contains("过程记录"), "要指向过程记录看进展：{n}");
    }

    /// 路由裁剪豁免（#9）：插件工具任何意图下保留；内置按白名单
    #[test]
    fn routing_keeps_plugin_tools_regardless_of_intent() {
        use crate::tools::ToolOrigin;
        let allowed = ["glob", "search_content", "get_datetime"];
        assert!(routing_keeps(&ToolOrigin::Builtin, "glob", &allowed));
        assert!(!routing_keeps(&ToolOrigin::Builtin, "read_file", &allowed), "意图外内置应裁");
        // 插件工具不在任何静态白名单里，也必须保留（web_search 可用性）
        assert!(routing_keeps(&ToolOrigin::Plugin("web-tool".into()), "web_search", &allowed));
        assert!(routing_keeps(&ToolOrigin::Plugin("web-tool".into()), "web_fetch", &[]));
    }

    /// 服务错误分类（§16.17）：429/5xx/网络超时可续接；400/401 参数鉴权不重试
    #[test]
    fn retryable_service_error_classification() {
        assert!(is_retryable_service_error("服务返回 429：Too Many Requests"));
        assert!(is_retryable_service_error("服务返回 503：Service Unavailable"));
        assert!(is_retryable_service_error("服务返回 500：Internal Server Error"));
        assert!(is_retryable_service_error("请求失败：connection reset"));
        assert!(is_retryable_service_error("超过 300 秒没有收到任何数据，已断开"));
        // 参数/鉴权类：重试无意义
        assert!(!is_retryable_service_error("服务返回 400：invalid thinking parameter"));
        assert!(!is_retryable_service_error("服务返回 401：Unauthorized"));
        assert!(!is_retryable_service_error("服务返回 404：model not found"));
    }

    /// 续做消息判定（§16.16）：继续/接着/continue 前缀
    #[test]
    fn continuation_detection() {
        assert!(is_continuation("继续"));
        assert!(is_continuation("继续执行上面的计划"));
        assert!(is_continuation("接着修"));
        assert!(is_continuation("continue"));
        // 前缀匹配才触发：中段的「继续」不算
        assert!(!is_continuation("先说说思路，然后继续"));
        assert!(!is_continuation("帮我继续写"));
    }

    /// 轮内压缩切分（§16.11）：组边界不切 tool 配对；不足 keep 组返回 None；
    /// 头部保留 system + 首个 user（任务原文）
    #[test]
    fn plan_compact_split_respects_tool_pairing() {
        let m = |role: &str| json!({ "role": role, "content": "x" });
        // 标准序列：system, user, [assistant, tool, tool], [assistant, tool], [assistant]
        let msgs = vec![
            m("system"), m("user"),
            m("assistant"), m("tool"), m("tool"),
            m("assistant"), m("tool"),
            m("assistant"),
        ];
        let sp = plan_compact_split(&msgs, 2).expect("3 组应可切");
        assert_eq!(sp.head_end, 2, "头 = system + 任务原文");
        assert_eq!(sp.tail_start, 5, "尾从倒数第 2 组的组首开始");
        // 尾部起点必须是组边界（非 tool）——否则切坏配对
        assert_ne!(msgs[sp.tail_start].get("role").and_then(|r| r.as_str()), Some("tool"));
        // 组数不足 → None
        let short = vec![m("system"), m("user"), m("assistant"), m("tool")];
        assert!(plan_compact_split(&short, 2).is_none());
        // 中间夹 resample 的 user 提示：user 也是组边界，不破坏配对
        let with_hint = vec![
            m("system"), m("user"),
            m("assistant"), m("tool"),
            m("user"),
            m("assistant"), m("tool"),
            m("assistant"), m("tool"),
        ];
        let sp = plan_compact_split(&with_hint, 2).expect("3 组应可切");
        assert_eq!(msgs[sp.head_end - 1].get("role").and_then(|r| r.as_str()), Some("user"));
        assert_ne!(with_hint[sp.tail_start].get("role").and_then(|r| r.as_str()), Some("tool"));
    }

    /// 批内去重范围（§16.8）：写入/媒体不去重；读/查询/插件都去重
    #[test]
    fn dedupable_tool_excludes_writes_and_media() {
        for n in ["read_file", "glob", "search_content", "web_search", "web_fetch", "get_datetime", "calculator"] {
            assert!(dedupable_tool(n), "{} 应可去重", n);
        }
        for n in ["write_file", "edit_file", "delete_file", "generate_image", "generate_video"] {
            assert!(!dedupable_tool(n), "{} 不应去重", n);
        }
    }

    /// 重采样判定（§11.1）：写入类补全残缺 → 重采；正常/非写入残缺/空参 → 不重采
    #[test]
    fn needs_resample_flags_truncated_writes() {
        use crate::provider::ToolCall;
        let tc = |name: &str, args: &str| ToolCall {
            id: "x".to_string(),
            name: name.to_string(),
            arguments: args.to_string(),
        };
        // 截断的半截 JSON + 写入类 → 重采（真机事故形态）
        assert!(needs_resample(&[tc("write_file", r#"{"path":"a.txt","content":"half"#)]));
        // 同样残缺但非写入类 → 不重采（补全后可安全执行）
        assert!(!needs_resample(&[tc("read_file", r#"{"path":"a.txt"#)]));
        // 正常参数 → 不重采
        assert!(!needs_resample(&[tc("write_file", r#"{"path":"a.txt","content":"hi"}"#)]));
        // 空参（模型真没传，Failed 但 blank）→ 不重采
        assert!(!needs_resample(&[tc("calculator", "")]));
    }

    /// 技能清单注入（§9.2）：媒体技能不进清单、空库不注入、desc 空回落展示名、超限截断注明
    #[test]
    fn skill_catalog_lists_only_agent_skills() {
        use crate::config::{MediaMode, Skill};
        let mk = |trigger: &str, desc: &str, mode: Option<MediaMode>| Skill {
            id: format!("id-{trigger}"),
            trigger: trigger.to_string(),
            name: format!("技能{trigger}"),
            desc: desc.to_string(),
            content: "正文".to_string(),
            mode,
            refs: Vec::new(),
            created_at: 0,
            updated_at: 0,
        };
        // 空库 / 全媒体技能 → 不注入
        assert!(skill_catalog_hint(&[]).is_none());
        assert!(skill_catalog_hint(&[mk("draw", "画图", Some(MediaMode::Image))]).is_none());
        // 对话技能进清单；绘图技能排除；desc 空回落展示名
        let skills = vec![
            mk("translate", "中英互译", None),
            mk("draw", "画图", Some(MediaMode::Image)),
            mk("noisy", "", Some(MediaMode::Chat)),
        ];
        let hint = skill_catalog_hint(&skills).expect("应生成清单");
        assert!(hint.contains("- translate — 中英互译"), "{hint}");
        assert!(!hint.contains("draw"), "绘图技能不应进清单：{hint}");
        assert!(hint.contains("- noisy — 技能noisy"), "desc 空回落展示名：{hint}");
        assert!(hint.contains("read_skill"), "要指明先读全文再动手：{hint}");
        // 超上限截断并注明数量
        let many: Vec<Skill> = (0..35).map(|i| mk(&format!("s{i}"), "d", None)).collect();
        let hint = skill_catalog_hint(&many).expect("应生成清单");
        assert!(hint.contains("还有 5 个技能未列出"), "截断要注明数量：{hint}");
    }

    // 熔断与收尾总结轮依赖 AppHandle / LLM，不在纯函数层测——真机验收见
    // 《Agent框架升级方案_对标libr-agent.md》§5.3（与 run_conversation 现状同口径）。
}

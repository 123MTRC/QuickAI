use base64::Engine;
use futures_util::StreamExt;
use serde_json::{json, Value as Json};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Emitter};

// ---------------------------------------------------------------------------
// 对话链路的超时
//
// 为什么要加：`reqwest` **默认没有任何超时**。「连不上 / 被拒绝 / DNS 失败」确实会立刻
// 返回错误（下面还有 3 次重试），但「连上了、服务端就是不返回」（过载 / 假死 / 代理挂起）
// 会永久挂住 —— 前端 busy 解除不了，只能重启应用。工具链路早已有超时（见 `client_with`），
// 对话流此前是全仓唯一裸奔的 IO。
//
// 时间给得宽松是刻意的：这些都是**兜底**而非限制，正常请求远达不到；宁可晚一点报错，
// 也不能打断一次正常的长输出。
// ---------------------------------------------------------------------------
/// 建连超时：只管握手阶段。防火墙丢包时不会立刻失败，默认要等 OS 超时（几十秒起步）。
const CHAT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// 流式**空闲**超时：连续这么久一个字节都没到，才算服务端挂起。
/// 用"空闲"而非"总时长"—— 正常长回答会持续有字节到达，不会被误杀。
const CHAT_STREAM_IDLE_TIMEOUT: u64 = 300;
/// 非流式补全（`chat_once`，如会话摘要压缩）的总超时
const CHAT_ONCE_TOTAL_TIMEOUT: u64 = 300;
/// 拉模型列表 / 测连通性的总超时（正常毫秒级，给个宽松上限即可）
const LIST_MODELS_TOTAL_TIMEOUT: u64 = 60;

/// 对话链路的客户端：与工具链路 `client_with()` 同思路，按调用形态决定要不要总超时。
fn chat_client(total: Option<u64>) -> reqwest::Client {
    let mut b = reqwest::Client::builder().connect_timeout(CHAT_CONNECT_TIMEOUT);
    if let Some(t) = total {
        b = b.timeout(Duration::from_secs(t));
    }
    b.build().unwrap_or_else(|_| reqwest::Client::new())
}

/// 视频轮询的结果
pub enum PollOutcome {
    /// 响应里直接带了地址
    Done(String),
    /// 已完成，但地址不在 JSON 里，需要从 content 端点下载（Sora 风格）
    NeedContent,
    /// 仍在处理，附带状态说明
    Pending(String),
}

/// 一次工具调用（从流式响应里重组出来）
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

/// 一次流式响应里的 token 用量（来自 OpenAI 兼容的 stream_options.include_usage 回传）。
/// 各字段缺省为 0；多轮 agent 循环里用 `saturating_add` 累加。
#[derive(Default, Clone, Copy)]
pub struct Usage {
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
    pub total_tokens: u32,
    // 本轮（含多轮 agent 循环）总耗时，毫秒；由 run_conversation 在结束时填入
    pub elapsed_ms: u64,
}
impl Usage {
    pub fn saturating_add(self, o: Usage) -> Usage {
        Usage {
            prompt_tokens: self.prompt_tokens.saturating_add(o.prompt_tokens),
            completion_tokens: self.completion_tokens.saturating_add(o.completion_tokens),
            total_tokens: self.total_tokens.saturating_add(o.total_tokens),
            elapsed_ms: self.elapsed_ms.saturating_add(o.elapsed_ms),
        }
    }
}

/// 粗估一段文本的 token 数（P4 上下文工程，方案 §11.1）。
///
/// 规则：CJK 字符 ≈ 1 token/字，其余 ≈ 4 字符/token（主流 tokenizer 对中文的
/// 实际表现区间取保守值）。**只用于压缩触发与 resume-fit 校验**——判据要的
/// 是数量级，不值得为精确值引入 tokenizer 依赖。
/// 简易随机分数（0.0~1.0）：退避抖动用，不引入 rand crate
fn rand_frac() -> f64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    (nanos % 1000) as f64 / 1000.0
}

/// 全局 LLM 请求间距：确保相邻请求发起间隔 ≥ MIN_GAP_MS（自适应，§16.6）。
static LAST_LLM_REQUEST: tokio::sync::Mutex<Option<std::time::Instant>> =
    tokio::sync::Mutex::const_new(None);

/// 当前最小间距（毫秒）：429 时自动翻倍（记住疼痛），成功后逐次减半回落
/// 到 300ms——免费 API 的速率限额不需要配置，系统自己调谐。
static MIN_GAP_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(300);

/// 429 惩罚：把全局间距抬到 penalty（封顶 10s）。下一次请求起生效。
fn rate_penalty(ms: u64) {
    let v = ms.clamp(300, 10_000);
    MIN_GAP_MS.store(v, std::sync::atomic::Ordering::Relaxed);
}

/// 成功衰减：全局间距减半回落（不低于 300ms）。
fn rate_decay() {
    let _ = MIN_GAP_MS.fetch_update(
        std::sync::atomic::Ordering::Relaxed,
        std::sync::atomic::Ordering::Relaxed,
        |g: u64| Some(if g > 300 { (g / 2).max(300) } else { g }),
    );
}

async fn llm_request_spacing() {
    let mut last = LAST_LLM_REQUEST.lock().await;
    let min_gap = Duration::from_millis(
        MIN_GAP_MS.load(std::sync::atomic::Ordering::Relaxed),
    );
    if let Some(t) = *last {
        let elapsed = t.elapsed();
        if elapsed < min_gap {
            tokio::time::sleep(min_gap - elapsed).await;
        }
    }
    *last = Some(std::time::Instant::now());
}

/// 在途并发闸（§16.4）：限制**同时在跑**的 LLM 请求数——间距只错开发起时刻，
/// 流式请求一跑几十秒，多路并发时服务端按在途数限流（免费 API 常见 1-2），
/// 必须限在途而不是限发起。整个请求期间（含全部重试）持有许可。
/// 上限来自 `agent.max_concurrent_llm`（lib.rs 启动时 init；改动重启生效）。
static LLM_GATE: std::sync::OnceLock<Arc<tokio::sync::Semaphore>> = std::sync::OnceLock::new();
static LLM_GATE_DEFAULT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(2);

pub fn init_llm_gate(max: u32) {
    LLM_GATE_DEFAULT.store(max.max(1), std::sync::atomic::Ordering::SeqCst);
}

async fn llm_acquire() -> tokio::sync::OwnedSemaphorePermit {
    let max = LLM_GATE_DEFAULT.load(std::sync::atomic::Ordering::SeqCst) as usize;
    let sem = LLM_GATE.get_or_init(|| Arc::new(tokio::sync::Semaphore::new(max.max(1))));
    let permit = sem
        .clone()
        .acquire_owned()
        .await
        .expect("llm gate semaphore closed");
    // 拿到许可后再做 300ms 间距：并发峰值受闸限，起始时刻再错峰
    llm_request_spacing().await;
    permit
}

pub fn estimate_tokens(s: &str) -> u64 {
    let mut cjk = 0u64;
    let mut other = 0u64;
    for ch in s.chars() {
        // CJK 符号/表意/假名（0x3000..=0x9FFF）+ 兼容表意 + 全角符号，
        // 覆盖中英混排里「一字一 token」的部分
        if matches!(ch as u32,
            0x3000..=0x9FFF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF) {
            cjk += 1;
        } else {
            other += 1;
        }
    }
    cjk + other / 4
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 估算器（§11.1）：中文一字一 token、ASCII 四字一 token、混排各算各的。
    /// 判据用数量级，测试也只锚数量级与相对关系，不追精确值。
    #[test]
    fn estimate_tokens_cjk_vs_ascii() {
        let zh = "这是一段中文内容";
        assert_eq!(estimate_tokens(zh), 8, "8 个汉字应估 8");
        let en = "abcdefgh"; // 8 个 ASCII
        assert_eq!(estimate_tokens(en), 2, "8 个 ASCII 应估 2");
        // 混排：中文按字、英文按 1/4，互不干扰
        let mixed = "这是中文abcd";
        assert_eq!(estimate_tokens(mixed), 4 + 1);
        assert_eq!(estimate_tokens(""), 0);
    }
}

#[derive(Default)]
struct ToolCallAcc {
    id: String,
    name: String,
    arguments: String,
}

/// 流式对话，但支持 function calling：在流式输出文本的同时重组 tool_calls。
/// 返回 (最终文本, 工具调用列表)。文本会像 `stream_chat` 一样通过 `chat://chunk`
/// 实时推送；若本轮产生了 tool_calls，调用方负责执行并把结果回填后再来一轮。
///
/// 核心只负责把工具声明透传给模型、并把模型发起的 tool_call 交还给调用方路由，
/// 不实现任何具体工具逻辑。
pub async fn stream_chat_with_tools(
    app: &AppHandle,
    base_url: &str,
    api_key: &str,
    model: &str,
    messages: Vec<Json>,
    tools: &[Json],
    // tool_choice：auto（模型自决）/ required（强制先调工具）/ none（不给工具）
    tool_choice: &str,
    // 取消标志：置位后立刻停止读流，**已收到的内容照常返回**（由调用方收尾落库）
    cancel: Arc<AtomicBool>,
    // 显式请求思考（GLM 系需要 thinking 参数；§13.9）。不支持的服务可能忽略或 400
    request_thinking: bool,
    // 输出 token 上限：0 = 不传（服务默认）。大参数写入靠它防截断（§13.13）
    max_output_tokens: u64,
) -> Result<(String, Vec<ToolCall>, Usage, String), String> {
    let url = format!("{}/chat/completions", base_url.trim_end_matches('/'));

    // 留一份副本：流式若拿不到 arguments，需要用非流式再请求一次（见文末的兜底）
    let messages_for_fallback = messages.clone();

    let mut body = json!({
        "model": model,
        "messages": messages,
        "stream": true,
        // 让兼容接口在最后一帧回传 usage（prompt/completion/total tokens）。
        // 个别不兼容的 provider 可能对此字段 400，到时按错误提示处理。
        "stream_options": { "include_usage": true },
    });
    if !tools.is_empty() {
        body["tools"] = json!(tools);
        // 缺省回落 auto；非法值也按 auto 处理，避免服务端报错
        let tc = match tool_choice.trim() {
            "required" => "required",
            "none" => "none",
            _ => "auto",
        };
        body["tool_choice"] = json!(tc);
    }
    if request_thinking {
        body["thinking"] = json!({ "type": "enabled" });
    }
    if max_output_tokens > 0 {
        body["max_tokens"] = json!(max_output_tokens);
    }


    // 上游偶发 503（队列满）/ 429（限流）时退避重试，避免一次抖动就整轮对话失败。
    // 也覆盖瞬时网络错误。
    // 退避策略（§16.1，对标 libr）：指数 + 抖动 base*2^(n-1)*(0.75~1.25)；
    // 429 最多 5 次（比 503 多两轮——异步 spawn 并发时 429 是常态不是异常）。
    const MAX_ATTEMPTS_503: u32 = 3;
    const MAX_ATTEMPTS_429: u32 = 5;
    let mut attempt = 0u32;
    // 在途并发闸（§16.4）：整个请求含全部重试持有——释放前别的 LLM 请求进不来
    let _gate = llm_acquire().await;
    loop {
        attempt += 1;
        // 流式：只给建连超时，不给总超时（长回答会被总超时切断）。
        // "连上了不返回"由下面的逐块空闲超时兜住。
        let client = chat_client(None);
        let mut reqb = client.post(&url).header("Content-Type", "application/json");
        if !api_key.trim().is_empty() {
            reqb = reqb.header("Authorization", format!("Bearer {}", api_key));
        }

        let resp = match reqb.json(&body).send().await {
            Ok(r) => r,
            Err(e) => {
                if attempt < MAX_ATTEMPTS_503 {
                    let base = 500u64 * (1 << (attempt - 1)); // 500, 1000, 2000ms
                    let jitter = 0.75 + rand_frac() * 0.5; // ±25%
                    tokio::time::sleep(Duration::from_millis((base as f64 * jitter) as u64)).await;
                    continue;
                }
                return Err(format!("请求失败：{}", e));
            }
        };

        if !resp.status().is_success() {
            let status = resp.status();
            if (status == 503 || status == 429) && attempt < MAX_ATTEMPTS_429 {
                // Retry-After 优先（§16.4）：服务端说等多久就等多久（封顶 60s）
                let retry_after = resp
                    .headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.trim().parse::<u64>().ok())
                    .unwrap_or(0)
                    .min(60);
                if retry_after > 0 {
                    tokio::time::sleep(Duration::from_secs(retry_after)).await;
                    continue;
                }
                let base = 800u64 * (1 << (attempt - 1).min(4)); // 800, 1600, 3200, 6400, 12800ms
                let jitter = 0.75 + rand_frac() * 0.5;
                tokio::time::sleep(Duration::from_millis((base as f64 * jitter) as u64)).await;
                continue;
            }
            let b = resp.text().await.unwrap_or_default();
            let brief: String = b.chars().take(300).collect();
            return Err(format!("服务返回 {}：{}", status, brief));
        }

        let mut stream = resp.bytes_stream();
        let mut buf = String::new();
        let mut full = String::new();
        // 本轮思考内容（reasoning_content）：随返回值带回，由 agent 层随 Out 落库（§13.4）
        let mut think = String::new();
        let mut usage = Usage::default();
        // 参数流式指示（§13.13）：本轮首个 tool_call 参数增量到达时通知前端——
        // 大写入的参数要流很久，这段「无声期」此前零反馈，像卡死
        let mut args_seen = false;
        let mut acc: Vec<ToolCallAcc> = Vec::new();

        // 按 **1 秒粒度**等下一块，而不是一次性 timeout 整段：
        // 这样「停止」请求最多 1 秒就被看见（否则要等到下一次来数据，等于取消不了），
        // 同时用累计的 idle 保留原来的空闲超时语义 —— 持续有字节的长回答不受影响。
        let mut idle = Duration::ZERO;
        loop {
            if cancel.load(Ordering::SeqCst) {
                // 用户点了「停止」：立刻停读，已收到的内容照常返回（由调用方收尾落库）
                break;
            }
            let item = tokio::time::timeout(Duration::from_secs(1), stream.next()).await;
            let bytes = match item {
                Ok(Some(v)) => {
                    idle = Duration::ZERO;
                    v.map_err(|e| format!("读取响应失败：{}", e))?
                }
                // 流正常结束
                Ok(None) => break,
                Err(_) => {
                    idle += Duration::from_secs(1);
                    if idle >= Duration::from_secs(CHAT_STREAM_IDLE_TIMEOUT) {
                        return Err(format!(
                            "超过 {} 秒没有收到任何数据，已断开（服务端可能挂起）",
                            CHAT_STREAM_IDLE_TIMEOUT
                        ));
                    }
                    continue;
                }
            };
            buf.push_str(&String::from_utf8_lossy(&bytes));

            while let Some(pos) = buf.find('\n') {
                let line: String = buf.drain(..=pos).collect();
                let line = line.trim();
                let Some(data) = line.strip_prefix("data:") else {
                    continue;
                };
                let data = data.trim();
                if data.is_empty() || data == "[DONE]" {
                    continue;
                }
                if let Ok(v) = serde_json::from_str::<Json>(data) {
                    // 最后一帧常带 usage（choices 为空、usage 在顶层）；部分 provider 也可能与 content 同帧
                    if let Some(u) = v.get("usage").and_then(|x| x.as_object()) {
                        usage.prompt_tokens = u
                            .get("prompt_tokens")
                            .and_then(|x| x.as_u64())
                            .unwrap_or(usage.prompt_tokens as u64) as u32;
                        usage.completion_tokens = u
                            .get("completion_tokens")
                            .and_then(|x| x.as_u64())
                            .unwrap_or(usage.completion_tokens as u64) as u32;
                        usage.total_tokens = u
                            .get("total_tokens")
                            .and_then(|x| x.as_u64())
                            .unwrap_or(usage.total_tokens as u64) as u32;
                    }
                    if let Some(arr) = v["choices"][0]["delta"]["tool_calls"].as_array() {
                        if !args_seen {
                            args_seen = true;
                            let _ = app.emit("chat://toolargs", json!({}));
                        }
                        for tc in arr {
                            let idx = tc["index"].as_u64().unwrap_or(0) as usize;
                            while acc.len() <= idx {
                                acc.push(ToolCallAcc::default());
                            }
                            let a = &mut acc[idx];
                            if let Some(id) = tc["id"].as_str() {
                                a.id = id.to_string();
                            }
                            if let Some(n) = tc["function"]["name"].as_str() {
                                a.name = n.to_string();
                            }
                            if let Some(args) = tc["function"]["arguments"].as_str() {
                                a.arguments.push_str(args);
                            }
                        }
                    } else if let Some(r) = v["choices"][0]["delta"]["reasoning_content"]
                        .as_str()
                        .or_else(|| v["choices"][0]["delta"]["reasoning"].as_str())
                    {
                        // 思考增量（DeepSeek/GLM 系用 reasoning_content，少数用 reasoning）。
                        // 与正文分通道推送（§13.3），前端分别累积、思考默认折叠显示。
                        think.push_str(r);
                        let _ = app.emit("chat://think", r.to_string());
                    } else if let Some(chunk) = v["choices"][0]["delta"]["content"].as_str() {
                        // 空串心跳包直接丢弃；思考阶段的纯空白包无法与正文段落的换行区分，
                        // 由 agent 层在封口时统一 trim（§13.10）
                        if !chunk.is_empty() {
                            full.push_str(chunk);
                            let _ = app.emit("chat://chunk", chunk.to_string());
                        }
                    }
                }
            }
        }

        let tool_calls: Vec<ToolCall> = acc
            .into_iter()
            .filter(|a| !a.name.is_empty())
            .map(|a| ToolCall {
                id: a.id,
                name: a.name,
                arguments: a.arguments,
            })
            .collect();

        // **兜底**：部分 provider / 中转在流式响应里不回传 tool_calls 的 arguments 分片
        // （表现为工具名拿得到、参数却是空串）。此时改用**非流式**再请求一次来补齐 ——
        // 否则工具只能报「没有携带任何参数」，模型反复重发也依然拿不到。
        if tool_calls
            .iter()
            .any(|c| !c.name.is_empty() && c.arguments.trim().is_empty())
        {
            // 注意用 clone：外层是重试循环，move 掉会让后续尝试拿不到副本
            if let Ok((_, fixed)) = chat_once_with_tools(
                base_url,
                api_key,
                model,
                messages_for_fallback.clone(),
                tools,
                tool_choice,
            )
            .await
            {
                if fixed.iter().any(|c| !c.arguments.trim().is_empty()) {
                    return Ok((full, fixed, usage, think));
                }
            }
        }

        return Ok((full, tool_calls, usage, think));
    }
}

/// 拉取服务端可用模型列表（GET /models），同时可用来测试连通性。
/// 一次**静默**的非流式补全：不向前端推任何事件。
///
/// 供内部用途（如会话摘要压缩）使用——这类调用不该在界面上冒出一段流式文本，
/// 也不参与工具循环。因此与 `stream_chat_with_tools` 分开，避免复用时把事件带出去。
pub async fn chat_once(
    base_url: &str,
    api_key: &str,
    model: &str,
    messages: Vec<Json>,
) -> Result<String, String> {
    chat_once_ex(base_url, api_key, model, messages)
        .await
        .map(|(t, _)| t)
}

/// 带思考返回的 chat_once（§13.11）：非流式响应同样可能带 reasoning_content
/// （GLM 系在非流式里也回思考）——收尾总结轮要展示思考，其余调用方用 chat_once。
pub async fn chat_once_ex(
    base_url: &str,
    api_key: &str,
    model: &str,
    messages: Vec<Json>,
) -> Result<(String, String), String> {
    let url = format!("{}/chat/completions", base_url.trim_end_matches('/'));
    let body = json!({
        "model": model,
        "messages": messages,
        "stream": false,
    });

    // 在途并发闸（§16.4）：持有至请求结束
    let _gate = llm_acquire().await;
    // 非流式：可以给总超时（不会有"长输出被切断"的问题）
    let client = chat_client(Some(CHAT_ONCE_TOTAL_TIMEOUT));
    let mut reqb = client.post(&url).header("Content-Type", "application/json");
    if !api_key.trim().is_empty() {
        reqb = reqb.header("Authorization", format!("Bearer {}", api_key));
    }
    let resp = reqb
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("请求失败：{}", e))?;
    if !resp.status().is_success() {
        let status = resp.status();
        if status.as_u16() == 429 {
            // 惩罚（§16.6）：chat_once 无重试，但下一个请求必须被拉开
            let ra = resp
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim().parse::<u64>().ok())
                .unwrap_or(0);
            rate_penalty(if ra > 0 { ra * 1000 } else { 1600 });
        }
        let b = resp.text().await.unwrap_or_default();
        let brief: String = b.chars().take(300).collect();
        return Err(format!("服务返回 {}：{}", status, brief));
    }
    // 200：衰减（§16.6）
    rate_decay();
    let v: Json = resp
        .json()
        .await
        .map_err(|e| format!("解析响应失败：{}", e))?;
    let text = v
        .get("choices")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(|t| t.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if text.is_empty() {
        return Err("模型没有返回内容".to_string());
    }
    // 思考内容（reasoning_content / reasoning 两种方言，与流式同一口径）
    let thinking = v["choices"][0]["message"]["reasoning_content"]
        .as_str()
        .or_else(|| v["choices"][0]["message"]["reasoning"].as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    Ok((text, thinking))
}

/// **非流式**对话 + function calling。
///
/// 用途：作为**流式 tool_calls 的兜底**。部分 provider / 中转在流式响应里会丢掉
/// `function.arguments` 的分片数据（表现：工具名拿得到、参数却是空的），
/// 此时改用非流式再请求一次即可拿到完整参数 —— 见 `agent::run_conversation` 里的回退逻辑。
pub async fn chat_once_with_tools(
    base_url: &str,
    api_key: &str,
    model: &str,
    messages: Vec<Json>,
    tools: &[Json],
    // 与 `stream_chat_with_tools` 同语义：auto / required / none，非法值按 auto
    tool_choice: &str,
) -> Result<(String, Vec<ToolCall>), String> {
    let url = format!("{}/chat/completions", base_url.trim_end_matches('/'));
    let tc = match tool_choice.trim() {
        "required" => "required",
        "none" => "none",
        _ => "auto",
    };
    let body = json!({
        "model": model,
        "messages": messages,
        "tools": tools,
        "tool_choice": tc,
        "stream": false,
    });
    let client = chat_client(Some(CHAT_ONCE_TOTAL_TIMEOUT));
    let mut reqb = client.post(&url).header("Content-Type", "application/json");
    if !api_key.trim().is_empty() {
        reqb = reqb.header("Authorization", format!("Bearer {}", api_key));
    }
    let resp = reqb
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("请求失败：{}", e))?;
    if !resp.status().is_success() {
        let status = resp.status();
        if status.as_u16() == 429 {
            rate_penalty(1600);
        }
        let b = resp.text().await.unwrap_or_default();
        let brief: String = b.chars().take(300).collect();
        return Err(format!("服务返回 {}：{}", status, brief));
    }
    rate_decay();
    let v: Json = resp
        .json()
        .await
        .map_err(|e| format!("解析响应失败：{}", e))?;

    let msg = &v["choices"][0]["message"];
    let text = msg["content"].as_str().unwrap_or("").to_string();
    let mut calls = Vec::new();
    if let Some(arr) = msg["tool_calls"].as_array() {
        for tc in arr {
            let name = tc["function"]["name"].as_str().unwrap_or("").to_string();
            if name.is_empty() {
                continue;
            }
            calls.push(ToolCall {
                id: tc["id"].as_str().unwrap_or("").to_string(),
                name,
                arguments: tc["function"]["arguments"].as_str().unwrap_or("").to_string(),
            });
        }
    }
    Ok((text, calls))
}

pub async fn list_models(base_url: &str, api_key: &str) -> Result<Vec<String>, String> {
    let url = format!("{}/models", base_url.trim_end_matches('/'));

    // 拉模型 / 测连通性：正常毫秒级返回，给个宽松上限防止按钮一直转
    let client = chat_client(Some(LIST_MODELS_TOTAL_TIMEOUT));
    let mut req = client.get(&url);
    if !api_key.trim().is_empty() {
        req = req.header("Authorization", format!("Bearer {}", api_key));
    }

    let resp = req.send().await.map_err(|e| format!("连接失败：{}", e))?;
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        let brief: String = body.chars().take(200).collect();
        return Err(format!("服务返回 {}：{}", status, brief));
    }

    let v: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| format!("解析响应失败：{}", e))?;

    let mut ids: Vec<String> = v["data"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|m| m["id"].as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();

    if ids.is_empty() {
        if let Some(arr) = v.as_array() {
            ids = arr
                .iter()
                .filter_map(|m| {
                    m["id"]
                        .as_str()
                        .or_else(|| m.as_str())
                        .map(|s| s.to_string())
                })
                .collect();
        }
    }

    ids.sort();
    ids.dedup();
    Ok(ids)
}

/// 从响应里尽力提取视频地址（兼容 data 为对象/数组、各家字段名不同）
fn first_video_url(v: &serde_json::Value) -> Option<String> {
    let keys = [
        "video_url",
        "url",
        "download_url",
        "result_url",
        "video",
        "file_url",
        "file",
        "output_url",
        "path",
        "video_path",
        "result",
        "output",
    ];
    let ok = |s: &str| s.starts_with("http") || s.starts_with("//");

    for k in keys {
        if let Some(s) = v["data"][k].as_str() {
            if ok(s) {
                return Some(s.to_string());
            }
        }
    }
    for k in keys {
        if let Some(s) = v["data"][0][k].as_str() {
            if ok(s) {
                return Some(s.to_string());
            }
        }
    }
    for p in [
        v["data"]["output"]["url"].as_str(),
        v["data"]["result"]["url"].as_str(),
        v["data"]["result"]["video_url"].as_str(),
        v["data"]["data"]["url"].as_str(),
        v["data"]["output"].as_str(),
        // Agnes / 部分服务把地址放在 metadata 里
        v["metadata"]["url"].as_str(),
        v["metadata"]["video_url"].as_str(),
        v["metadata"]["result"]["url"].as_str(),
        v["metadata"]["result_url"].as_str(),
    ] {
        if let Some(s) = p {
            if ok(s) {
                return Some(s.to_string());
            }
        }
    }
    for k in keys {
        if let Some(s) = v[k].as_str() {
            if ok(s) {
                return Some(s.to_string());
            }
        }
    }
    None
}

/// 提取任务 ID：字符串或数字，可能在 data 内也可能在顶层
fn extract_task_id(v: &serde_json::Value) -> Option<String> {
    for k in ["video_id", "task_id", "id", "job_id", "taskId", "jobId"] {
        if let Some(s) = v["data"][k].as_str() {
            return Some(s.to_string());
        }
        if let Some(n) = v["data"][k].as_i64() {
            return Some(n.to_string());
        }
        if let Some(s) = v[k].as_str() {
            return Some(s.to_string());
        }
        if let Some(n) = v[k].as_i64() {
            return Some(n.to_string());
        }
    }
    None
}

/// 轮询异步视频任务。
/// 返回 Ok((Some(url), _)) 表示已完成；Ok((None, note)) 表示仍在处理，note 是状态说明。
/// 各家异步接口不统一，这里按顺序尝试常见端点与字段名。
pub async fn poll_video(
    base_url: &str,
    api_key: &str,
    task_id: &str,
    model: &str,
    limits: crate::config::ToolLimits,
) -> Result<PollOutcome, String> {
    let base = base_url.trim_end_matches('/');
    // agnes 查询端点在 host 根路径（官方示例在 /v1 之外），需剥掉 base 末尾的 /v1。
    let agnes_root = base.trim_end_matches("/v1");
    let candidates = [
        // agnes 专属轮询：GET {host}/agnesapi?video_id=...&model_name=...（顶层 url 字段即视频地址）
        format!("{}/agnesapi?video_id={}&model_name={}", agnes_root, task_id, model),
        format!("{}/video/generations/{}", base, task_id),
        format!("{}/videos/{}", base, task_id),
        format!("{}/tasks/{}", base, task_id),
        format!("{}/jobs/{}", base, task_id),
    ];

    let client = client_with(limits);
    let mut last_note = String::from("处理中");
    let mut last_text = String::new();

    for url in candidates {
        let mut req = client.get(&url);
        if !api_key.trim().is_empty() {
            req = req.header("Authorization", format!("Bearer {}", api_key));
        }

        let resp = match req.send().await {
            Ok(r) => r,
            Err(e) => {
                last_note = format!("查询失败：{}", e);
                continue;
            }
        };

        if resp.status().as_u16() == 404 {
            continue;
        }

        let text = resp.text().await.unwrap_or_default();
        last_text = text.clone();
        let v: serde_json::Value =
            serde_json::from_str(&text).unwrap_or_else(|_| json!({ "raw": text }));

        // 状态可能在顶层 code，也可能在 status / state
        let status = [
            v["code"].as_str(),
            v["status"].as_str(),
            v["data"]["status"].as_str(),
            v["data"]["state"].as_str(),
            v["state"].as_str(),
        ]
        .into_iter()
        .flatten()
        .next()
        .unwrap_or("")
        .to_lowercase();

        if status.contains("fail") || status.contains("error") || status.contains("cancel") {
            return Err(format!(
                "生成失败：{}",
                &text.chars().take(300).collect::<String>()
            ));
        }

        // 顶层 url 字段即视频地址（agnes 文档：completed 时从顶层 url 获取）。优先直接返回地址。
        if let Some(u) = first_video_url(&v) {
            return Ok(PollOutcome::Done(u));
        }

        // 终态严格判定：仅当 status 明确为 completed 才算完成（agnes 文档取值为 completed / failed / processing）。
        // 以前把 "success" 也算完成，会误判“接口受理成功”为“视频已生成”，导致提前走下载。
        if status == "completed" {
            return Ok(PollOutcome::NeedContent);
        }

        // 有 progress 字段就显示百分比
        if let Some(p) = v["progress"].as_i64() {
            last_note = format!("生成中 {}%", p);
        } else if let Some(p) = v["progress"].as_f64() {
            last_note = format!("生成中 {:.0}%", p);
        } else if !status.is_empty() {
            last_note = status;
        }
    }

    if last_note.contains("查询失败") {
        return Err(last_note);
    }

    // 附带原始响应片段，便于排查字段结构
    let brief: String = last_text.chars().take(220).collect();
    Ok(PollOutcome::Pending(format!("{} | {}", last_note, brief)))
}

/// 下载已完成的视频到本地，返回本地文件路径。
/// Sora 风格接口的视频内容在 /videos/{id}/content，且必须带 API Key。
pub async fn download_video(
    app: &tauri::AppHandle,
    base_url: &str,
    api_key: &str,
    task_id: &str,
    limits: crate::config::ToolLimits,
) -> Result<String, String> {
    use tauri::Manager;

    let base = base_url.trim_end_matches('/');
    let candidates = [
        format!("{}/videos/{}/content", base, task_id),
        format!("{}/video/generations/{}/content", base, task_id),
        format!("{}/videos/{}/download", base, task_id),
    ];

    let client = client_with(limits);
    let mut last_err = String::from("未找到可下载的视频内容");

    for url in candidates {
        let mut req = client.get(&url);
        if !api_key.trim().is_empty() {
            req = req.header("Authorization", format!("Bearer {}", api_key));
        }

        let resp = match req.send().await {
            Ok(r) => r,
            Err(e) => {
                last_err = format!("下载请求失败：{}", e);
                continue;
            }
        };

        if !resp.status().is_success() {
            last_err = format!("下载失败：HTTP {}", resp.status());
            continue;
        }

        let bytes = resp
            .bytes()
            .await
            .map_err(|e| format!("读取视频数据失败：{}", e))?;

        if bytes.len() < 1024 {
            last_err = String::from("返回内容过小，可能不是视频");
            continue;
        }

        // 落盘目录：设置了工作空间就落到 <工作空间>/videos/，否则回落默认数据目录。
        let ws = app
            .state::<crate::AppState>()
            .config
            .lock()
            .ok()
            .and_then(|c| crate::file_io::output_dir_for(&*c, "video"));
        let dir = match ws {
            Some(w) => w,
            None => app
                .path()
                .app_data_dir()
                .map_err(|e| format!("无法定位数据目录：{}", e))?
                .join("videos"),
        };
        std::fs::create_dir_all(&dir).map_err(|e| format!("创建目录失败：{}", e))?;

        let path = dir.join(format!("{}.mp4", task_id));
        std::fs::write(&path, &bytes).map_err(|e| format!("保存视频失败：{}", e))?;

        return Ok(path.to_string_lossy().to_string());
    }

    Err(last_err)
}

/// 图片生成（POST /images/generations）。
/// 返回 { kind: "url" | "b64", value }，kind=b64 时 value 是纯 base64。
pub async fn generate_image(
    base_url: &str,
    api_key: &str,
    model: &str,
    prompt: &str,
    size: &str,
    images: &[String],
    limits: crate::config::ToolLimits,
) -> Result<serde_json::Value, String> {
    let url = format!("{}/images/generations", base_url.trim_end_matches('/'));

    let client = client_with(limits);
    let mut req = client.post(&url).header("Content-Type", "application/json");
    if !api_key.trim().is_empty() {
        req = req.header("Authorization", format!("Bearer {}", api_key));
    }

    // 带参考图＝图生图：以 image 字段（data URL）提交。
    // 单张：image 为字符串（向后兼容旧单参考图行为）；
    // 多张：image 为 data URL 数组（OpenAI 兼容端点的多参考图约定，见 docs/DEVELOPMENT.md §10.1）。
    // 各家字段名不一，需要别的名字可在设置“附加参数”里覆盖。
    let mut body = json!({
        "model": model,
        "prompt": prompt,
        "n": 1,
        "size": size,
    });
    if !images.is_empty() {
        if let Some(o) = body.as_object_mut() {
            let val = if images.len() == 1 {
                json!(images[0])
            } else {
                json!(images)
            };
            o.insert("image".to_string(), val);
        }
    }

    let resp = req
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("请求失败：{}", e))?;

    let status = resp.status();
    let v: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| format!("解析失败：{}", e))?;

    if !status.is_success() {
        return Err(format!("服务返回 {}：{}", status, v));
    }

    let first = &v["data"][0];
    if let Some(u) = first["url"].as_str() {
        return Ok(json!({ "kind": "url", "value": u }));
    }
    if let Some(b) = first["b64_json"].as_str() {
        return Ok(json!({ "kind": "b64", "value": b }));
    }
    Err(format!("未识别的返回结构：{}", v))
}

/// 视频生成。各家接口不统一，按 OpenAI 风格 POST /video/generations，
/// 再尽力从返回里提取 url；提取不到就把原始响应当文本返回。
pub async fn generate_video(
    base_url: &str,
    api_key: &str,
    model: &str,
    prompt: &str,
    endpoint: Option<&str>,
    params: Option<&str>,
    images: &[String],
    // first_frame：首帧图片（公网 URL）；与 last_frame 至少提供一个 → keyframe 模式
    first_frame: Option<&str>,
    // last_frame：尾帧图片（公网 URL）
    last_frame: Option<&str>,
    limits: crate::config::ToolLimits,
) -> Result<serde_json::Value, String> {
    let base = base_url.trim_end_matches('/');

    // 基础请求体：model + prompt。视频参数（size / aspect_ratio / seconds）由界面经 params 合并进来。
    // 字段命名对齐 agnes 视频接口（size: "720P"、aspect_ratio、seconds 字符串）。
    let mut body = json!({ "model": model, "prompt": prompt });

    // 用户附加参数（界面动态参数；设置静态参数已先在命令层合并）覆盖进 body
    if let Some(p) = params {
        let p = p.trim();
        if !p.is_empty() {
            let extra: serde_json::Value = serde_json::from_str(p)
                .map_err(|e| format!("附加参数不是合法 JSON：{}", e))?;
            if let Some(obj) = extra.as_object() {
                if let Some(b) = body.as_object_mut() {
                    for (k, v) in obj {
                        b.insert(k.clone(), v.clone());
                    }
                }
            }
        }
    }

    // 模式与媒体：agnes 约定 text / keyframe / reference，三者媒体字段互斥（混传会 400）。
    // - keyframe（首尾帧）：first_frame / last_frame 各是公网 URL 字符串，至少提供一个；禁止 images/audios/videos
    // - reference（参考图）：images 为可公开访问的 URL 数组；禁止 first_frame/last_frame
    // - text：不带任何媒体
    // 注：其它厂商字段名可能不同，可用能力槽的「附加参数」覆盖。
    let has_frame = first_frame.map(|s| !s.trim().is_empty()).unwrap_or(false)
        || last_frame.map(|s| !s.trim().is_empty()).unwrap_or(false);

    if has_frame {
        if let Some(o) = body.as_object_mut() {
            o.insert("mode".to_string(), json!("keyframe"));
            if let Some(f) = first_frame {
                if !f.trim().is_empty() {
                    o.insert("first_frame".to_string(), json!(f));
                }
            }
            if let Some(l) = last_frame {
                if !l.trim().is_empty() {
                    o.insert("last_frame".to_string(), json!(l));
                }
            }
            // 首尾帧模式不允许参考图/音频，避免服务端 400
            o.remove("images");
        }
    } else if images.is_empty() {
        body["mode"] = json!("text");
    } else {
        body["mode"] = json!("reference");
        if let Some(o) = body.as_object_mut() {
            o.insert("images".to_string(), json!(images));
        }
    }

    let mut candidates: Vec<String> = Vec::new();
    if let Some(e) = endpoint {
        let e = e.trim();
        if !e.is_empty() {
            let path = if e.starts_with("http") {
                e.to_string()
            } else if e.starts_with('/') {
                format!("{}{}", base, e)
            } else {
                format!("{}/{}", base, e)
            };
            candidates.push(path);
        }
    }
    // agnes 视频提交端点为 /videos，优先尝试；其余为常见 OpenAI 风格回退。
    candidates.push(format!("{}/videos", base));
    candidates.push(format!("{}/video/generations", base));
    candidates.push(format!("{}/videos/generations", base));
    candidates.push(format!("{}/video", base));

    let client = client_with(limits);
    let mut last_err = String::new();
    let mut tried: Vec<String> = Vec::new();

    for url in candidates {
        let mut req = client.post(&url).header("Content-Type", "application/json");
        if !api_key.trim().is_empty() {
            req = req.header("Authorization", format!("Bearer {}", api_key));
        }

        let resp = match req.json(&body).send().await {
            Ok(r) => r,
            Err(e) => {
                last_err = format!("请求失败：{}", e);
                continue;
            }
        };

        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        let v: serde_json::Value = serde_json::from_str(&text).unwrap_or(json!({ "raw": text }));

        if !status.is_success() {
            // 404 表示路径不存在 → 换端点再试；其余状态码说明路径正确，只是参数/鉴权/限流有误，
            // 必须立即返回，绝不能再探测其它端点，否则会白白消耗免费额度（一次发送连发多端点 → 429）。
            if status == reqwest::StatusCode::NOT_FOUND {
                tried.push(format!(
                    "  {} → {} {}",
                    url,
                    status,
                    &text.chars().take(160).collect::<String>()
                ));
                continue;
            }
            let hint = if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
                "\n（已达到 API 速率限制：请稍候再试或升级套餐。每次发送只会请求一次，不必重复点击。）"
            } else {
                ""
            };
            return Err(format!(
                "视频提交失败：\n  {} → {} {}{}",
                url,
                status,
                &text.chars().take(220).collect::<String>(),
                hint
            ));
        }

        // 直接返回地址的情况
        if let Some(u) = first_video_url(&v) {
            return Ok(json!({ "kind": "url", "value": u }));
        }

        // 异步任务：任务 ID 可能是字符串也可能是数字，可能在 data 里也可能在顶层
        if let Some(id) = extract_task_id(&v) {
            return Ok(json!({ "kind": "task", "value": id }));
        }

        return Ok(json!({ "kind": "raw", "value": text }));
    }

    if tried.is_empty() {
        Err(last_err)
    } else {
        Err(format!(
            "视频提交失败，已尝试的端点：\n{}\n请在设置里为「视频」填写正确的提交路径。",
            tried.join("\n")
        ))
    }
}

/// 公网图床：把本地参考图（data URL 或本地路径）上传成可被第三方服务公开访问的 URL。
/// Agnes 视频等接口要求参考图是公网 URL，不接受 base64/data URL（见 docs/agens.txt）。
/// 已是 http(s) URL 的图片不在此处理（调用方应先判断、原样透传）。
///
/// 图床为全自定义上传：POST `endpoint` 的 multipart（文件字段 `file_field`，默认 image），
/// 从响应 JSON 的 `url_path`（默认 data.url）取回 URL。鉴权由 `auth_header` 决定：
/// 空 = `Authorization: Bearer <key>`；`header:NAME` = 用 NAME 头传 key；`query:NAME` = 用
/// NAME 查询参数传 key。ImgBB 等需要 key + 自动删除的场景，用 auth_header=query:key 与
/// expiration 字段即可（无需特殊分支）。
pub async fn upload_image_to_host(
    host: &crate::config::ImageHostConfig,
    image: &str,
    limits: crate::config::ToolLimits,
) -> Result<String, String> {
    if host.endpoint.trim().is_empty() {
        return Err("图床未配置：请填写接口地址（endpoint）".to_string());
    }
    let bytes = decode_image_bytes(image)?;
    let file_field = if host.file_field.trim().is_empty() {
        "image"
    } else {
        host.file_field.trim()
    };
    let part = reqwest::multipart::Part::bytes(bytes.to_vec())
        .file_name("reference.png")
        .mime_str("image/png")
        .unwrap_or_else(|_| reqwest::multipart::Part::bytes(bytes.to_vec()));
    let form = reqwest::multipart::Form::new().part(file_field.to_string(), part);
    let mut req = upload_client(limits).post(host.endpoint.trim()).multipart(form);
    // 鉴权：空 = Authorization: Bearer <key>；header:NAME / query:NAME 自定义
    if !host.api_key.trim().is_empty() {
        let key = host.api_key.trim().to_string();
        let spec = host.auth_header.trim();
        if spec.is_empty() {
            req = req.header("Authorization", format!("Bearer {}", key));
        } else if let Some(name) = spec.strip_prefix("header:") {
            let hn = reqwest::header::HeaderName::from_bytes(name.trim().as_bytes())
                .map_err(|_| "图床鉴权头名非法".to_string())?;
            let hv = reqwest::header::HeaderValue::from_str(&key)
                .map_err(|_| "图床鉴权值非法（含非 ASCII 字符）".to_string())?;
            req = req.header(hn, hv);
        } else if let Some(name) = spec.strip_prefix("query:") {
            let q = [(name.trim().to_string(), key.clone())];
            req = req.query(&q);
        } else {
            let hn = reqwest::header::HeaderName::from_bytes(spec.as_bytes())
                .map_err(|_| "图床鉴权头名非法".to_string())?;
            let hv = reqwest::header::HeaderValue::from_str(&key)
                .map_err(|_| "图床鉴权值非法（含非 ASCII 字符）".to_string())?;
            req = req.header(hn, hv);
        }
    }
    // 自动删除（秒）：作为额外查询参数附加（ImgBB 用 expiration）
    if host.expiration > 0 {
        let q = [("expiration".to_string(), host.expiration.to_string())];
        req = req.query(&q);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("图床上传失败：{}", e))?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!(
            "图床返回 {}：{}",
            status,
            &text.chars().take(200).collect::<String>()
        ));
    }
    let v: serde_json::Value = serde_json::from_str(&text).unwrap_or(serde_json::Value::Null);
    let path = if host.url_path.trim().is_empty() {
        "data.url"
    } else {
        host.url_path.trim()
    };
    match json_path_str(&v, path) {
        Some(u) => Ok(u),
        None => Err(format!(
            "图床未返回图片 URL（路径 {}）：{}",
            path,
            &text.chars().take(200).collect::<String>()
        )),
    }
}

/// 按工具的运行时上限构造客户端。
///
/// - `timeout` 为 `None` 时**不设**总超时——内置工具（生图/生视频）历来如此，
///   几百秒的视频才能跑完；改成默认限制会打断既有任务，所以只能由用户显式设置。
/// - 连接超时恒定生效且较短：服务连不上时要快速失败，而不是干等到总超时。
fn client_with(limits: crate::config::ToolLimits) -> reqwest::Client {
    let mut b = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(limits.connect.max(1)));
    if let Some(t) = limits.timeout {
        b = b.timeout(std::time::Duration::from_secs(t));
    }
    b.build().unwrap_or_else(|_| reqwest::Client::new())
}

/// 统一的上传客户端：带 UA（部分图床会拒绝无 UA 请求）。
/// 总超时默认 30 秒（上传历来有这个上限，避免挂死），用户可在工具参数里覆盖。
fn upload_client(limits: crate::config::ToolLimits) -> reqwest::Client {
    let mut b = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(limits.connect.max(1)))
        .user_agent("quickai/0.1");
    b = b.timeout(std::time::Duration::from_secs(limits.timeout.unwrap_or(30)));
    b.build().unwrap_or_else(|_| reqwest::Client::new())
}

/// 把 data URL 或本地路径解码为图片字节；http(s) URL 不应传入（调用方已过滤）
fn decode_image_bytes(image: &str) -> Result<Vec<u8>, String> {
    if let Some(stripped) = image.strip_prefix("data:") {
        // data:<mime>;base64,<data>
        let b64 = stripped
            .splitn(2, ',')
            .nth(1)
            .ok_or_else(|| "非法的 data URL（缺少逗号分隔）".to_string())?;
        base64::engine::general_purpose::STANDARD
            .decode(b64.trim())
            .map_err(|e| format!("解码图片失败：{}", e))
    } else {
        // 本地路径
        std::fs::read(image).map_err(|e| format!("读取本地图片失败：{}", e))
    }
}

/// 按点分隔路径（如 data.url / data.links.url）在 JSON 中取第一个字符串值
fn json_path_str(v: &serde_json::Value, path: &str) -> Option<String> {
    let mut cur = v;
    for seg in path.split('.') {
        cur = cur.get(seg)?;
    }
    cur.as_str().map(|s| s.to_string())
}

/// 调 embedding 端点（OpenAI 兼容 `POST /embeddings`，批量 input → 向量组）。
///
/// 消费者是记忆阶段 4 / 知识库（方案 §12.5）——本函数只打通能力，
/// 暂无内部调用方（经 `generate_embedding` 命令暴露，供前端/后续功能使用）。
/// 与 `chat_once` 同风格：静默、非流式、总超时。
pub async fn generate_embedding(
    base_url: &str,
    api_key: &str,
    model: &str,
    input: &[String],
) -> Result<Vec<Vec<f32>>, String> {
    if input.is_empty() {
        return Ok(Vec::new());
    }
    if model.trim().is_empty() {
        return Err("缺少 embedding 模型名".to_string());
    }
    let url = format!("{}/embeddings", base_url.trim_end_matches('/'));
    let body = json!({ "model": model, "input": input });
    let client = chat_client(Some(CHAT_ONCE_TOTAL_TIMEOUT));
    let mut reqb = client.post(&url).header("Content-Type", "application/json");
    if !api_key.trim().is_empty() {
        reqb = reqb.header("Authorization", format!("Bearer {}", api_key));
    }
    let resp = reqb.json(&body).send().await.map_err(|e| format!("请求失败：{}", e))?;
    let status = resp.status();
    let v: Json = resp.json().await.map_err(|e| format!("响应解析失败：{}", e))?;
    if !status.is_success() {
        let msg = v["error"]["message"].as_str().unwrap_or("");
        return Err(format!("embedding 服务返回 {}：{}", status.as_u16(), msg));
    }
    let data = v["data"]
        .as_array()
        .ok_or_else(|| "embedding 响应缺少 data 数组".to_string())?;
    let mut out = Vec::with_capacity(data.len());
    for item in data {
        let emb = item["embedding"].as_array().ok_or_else(|| "embedding 响应缺少向量".to_string())?;
        let vec: Vec<f32> = emb
            .iter()
            .filter_map(|x| x.as_f64().map(|f| f as f32))
            .collect();
        out.push(vec);
    }
    // 顺序保证：OpenAI 兼容服务按 input 顺序返回 data[].index，这里按 index 排一下防乱序
    let idx: Vec<usize> = data
        .iter()
        .map(|d| d["index"].as_u64().unwrap_or(0) as usize)
        .collect();
    let mut paired: Vec<(usize, Vec<f32>)> = idx.into_iter().zip(out).collect();
    paired.sort_by_key(|(i, _)| *i);
    Ok(paired.into_iter().map(|(_, v)| v).collect())
}

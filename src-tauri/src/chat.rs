//! 对话主流程：上下文构造、会话内压缩、发消息与重新生成。
//!
//! 从 `lib.rs` 拆出（计划见 `docs/巨石文件拆分计划.md`）。
//! 本轮只做搬运：位置变了，逻辑一行未改。

use serde_json::Value as Json;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::store::Conversation;
use crate::{agent, config, ensure_plugin_ready, find_provider, provider, store, AppState};

/// 由「轮次」构造喂给模型的上下文：只取每轮第 1 层（用户输入）与第 3 层中的文本产出。
/// 第 2 层过程（steps）与媒体/错误产出都是应用层记录，绝不进 messages（某些 provider 会因
/// 未知 role 直接 400）。exclude_turn 用于排除「正在生成的这一轮」，避免把它的旧产出喂回去。
pub(crate) fn build_prior(c: &store::Conversation, exclude_turn: Option<&str>) -> Vec<Json> {
    let cleared = c.context_cleared_at.unwrap_or(0);
    let summarized = c.summarized_upto.unwrap_or(0);
    let mut out: Vec<Json> = Vec::new();

    // 阶段 2 会话内压缩：已被摘要覆盖的早期轮次不再逐轮展开，改用一段摘要。
    // 注意这与"清空上下文"不同——记录一条没少，只是上下文里用摘要代替。
    if summarized > cleared {
        if let Some(sum) = &c.summary {
            if !sum.trim().is_empty() {
                out.push(serde_json::json!({
                    "role": "user",
                    "content": format!(
                        "（以下是本对话更早部分的压缩摘要，之后的才是完整内容）\n{}",
                        sum.trim()
                    )
                }));
            }
        }
    }

    for t in &c.turns {
        if t.created_at < cleared {
            continue;
        }
        // 已被摘要覆盖：跳过，避免与摘要重复
        if summarized > cleared && t.created_at < summarized {
            continue;
        }
        if let Some(ex) = exclude_turn {
            if t.id == ex {
                continue;
            }
        }
        if !t.user.text.trim().is_empty() {
            out.push(serde_json::json!({ "role": "user", "content": t.user.text }));
        }
        for o in &t.outs {
            if o.kind == "text" {
                if let Some(txt) = &o.text {
                    if !txt.trim().is_empty() {
                        out.push(serde_json::json!({ "role": "assistant", "content": txt }));
                    }
                }
            }
        }
    }
    out
}

/// 会话过长时把早期轮次压成一段摘要（阶段 2：会话内压缩；P4 改造，方案 §11.2/§11.3）。
///
/// 与「清空上下文」是两回事：清空是**丢弃式切断**（用户主动）；压缩是**自动行为**——
/// 记录一条没少，只是上下文里用这段摘要代替逐轮展开，需要原文时仍可
/// `read_conversation` 或导出取回。
///
/// 触发（任一命中）：未压缩轮数 > MAX_TURNS，或未压缩部分的估算 token 超过
/// `agent.context_budget_chars`（轮数少但单轮巨大的会话靠后者兜住）。
///
/// resume-fit：压完校验「摘要 + 保留段」仍在预算内；超了就把更多早期轮次
/// 并入再压（合并提示词天然支持增量），保留段下限 MIN_KEEP，最多 FIT_MAX 次；
/// 耗尽仍超就用最后一次成果（尽力而为）。失败只记日志，绝不打断对话。
pub(crate) async fn maybe_compress(
    app: &AppHandle,
    conversations: &Arc<Mutex<Vec<Conversation>>>,
    conv_id: &str,
    base_url: &str,
    api_key: &str,
    model: &str,
) {
    const MAX_TURNS: usize = 24;
    const KEEP_RECENT: usize = 8;
    /// resume-fit 的保留段下限：再压就要把「最近对话」也吞掉了
    const MIN_KEEP: usize = 2;
    /// resume-fit 每次并入的早期轮数
    const FIT_STEP: usize = 4;
    /// resume-fit 最多重压次数（每次都是一次摘要 LLM 调用，不能无限重试）
    const FIT_MAX: usize = 3;

    // 预算从配置读（§11.2）；0 = 不按字符压缩（退回纯轮数判据）
    let budget: u64 = {
        let state = app.state::<crate::AppState>();
        let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
        cfg.agent.context_budget_chars
    };

    // 收集未压缩窗口的 (created_at, 文本)。锁内只做收集，LLM 调用一律在锁外。
    let (window, mut prev_summary) = {
        let convs = conversations.lock().unwrap_or_else(|e| e.into_inner());
        let Some(c) = convs.iter().find(|x| x.id == conv_id) else {
            return;
        };
        let base = c
            .summarized_upto
            .unwrap_or(0)
            .max(c.context_cleared_at.unwrap_or(0));
        let window: Vec<(i64, String)> = c
            .turns
            .iter()
            .filter(|t| t.created_at >= base)
            .map(|t| {
                let outs: Vec<String> = t
                    .outs
                    .iter()
                    .filter(|o| o.kind == "text")
                    .filter_map(|o| o.text.as_ref())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                (
                    t.created_at,
                    format!("用户：{}\n助手：{}", t.user.text.trim(), outs.join("\n")),
                )
            })
            .collect();
        (window, c.summary.clone().unwrap_or_default())
    };
    if window.is_empty() {
        return;
    }

    // 触发判定：轮数超限 或 估算 token 超预算（§11.2）
    let est_all: u64 = window.iter().map(|(_, t)| provider::estimate_tokens(t)).sum();
    if window.len() <= MAX_TURNS + KEEP_RECENT && est_all <= budget {
        return;
    }

    // resume-fit 循环（§11.3）：初次按「留 KEEP_RECENT 轮」切；
    // 不合格就并入 FIT_STEP 轮再压（prompt 走「已有摘要合并」分支），直到合格/到底/耗尽。
    let mut keep = KEEP_RECENT.min(window.len().saturating_sub(1));
    let mut summary = String::new();
    let mut final_upto: i64 = 0;
    let mut last_fit = false;
    for _ in 0..FIT_MAX {
        let cut = window.len() - keep;
        if cut == 0 {
            break;
        }
        let upto = window[cut - 1].0 + 1;
        let texts: Vec<&str> = window[..cut].iter().map(|(_, t)| t.as_str()).collect();
        let prompt = if prev_summary.trim().is_empty() {
            format!(
                "请把下面这段对话压缩成一段简洁的中文摘要。\n\
                 要求：保留关键事实、用户需求、已得出的结论与待办；去掉寒暄与重复内容；\n\
                 客观第三人称叙述；600 字以内；不要添加对话里没有的内容。\n\n\
                 对话内容：\n{}",
                texts.join("\n\n")
            )
        } else {
            format!(
                "请把「已有摘要」和「新增对话」合并成一份连贯的中文摘要。\n\
                 要求：保留关键事实、用户需求、已得出的结论与待办；去掉寒暄与重复内容；\n\
                 客观第三人称叙述；600 字以内；不要添加原文里没有的内容。\n\n\
                 已有摘要：\n{}\n\n新增对话：\n{}",
                prev_summary.trim(),
                texts.join("\n\n")
            )
        };
        let msgs = vec![serde_json::json!({ "role": "user", "content": prompt })];
        match provider::chat_once(base_url, api_key, model, msgs).await {
            Ok(s) => {
                summary = s.trim().to_string();
                final_upto = upto;
                // resume-fit 校验：摘要 + 保留段的估算 token 仍在预算内才算合格
                let kept_est: u64 =
                    window[cut..].iter().map(|(_, t)| provider::estimate_tokens(t)).sum();
                let fit = provider::estimate_tokens(&summary) + kept_est <= budget;
                if fit || keep <= MIN_KEEP {
                    last_fit = fit;
                    break;
                }
                // 超预算：并入 FIT_STEP 轮早期内容再压；下一次 prompt 自动走合并分支
                prev_summary = summary.clone();
                keep = keep.saturating_sub(FIT_STEP).max(MIN_KEEP);
            }
            Err(e) => {
                // 失败维持现状（绝不打断对话）；本轮已产出的摘要也不落库——半截状态不如不动
                eprintln!("[quickai] 会话压缩失败（不影响对话）：{}", e);
                return;
            }
        }
    }
    if summary.trim().is_empty() {
        return;
    }
    if !last_fit {
        config::log_line(
            app,
            "compress: resume-fit 重试耗尽仍超预算，采用最后一次摘要（尽力而为）",
        );
    }
    {
        let mut convs = conversations.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = convs.iter_mut().find(|x| x.id == conv_id) {
            c.summary = Some(summary);
            c.summarized_upto = Some(final_upto);
        }
    }
    let snapshot = conversations.lock().unwrap_or_else(|e| e.into_inner()).clone();
    match store::save_all(app, &snapshot) {
        Ok(()) => config::log_line(
            app,
            &format!("会话压缩：{} 已生成摘要（覆盖到 {}）", conv_id, final_upto),
        ),
        Err(e) => eprintln!("[quickai] 会话摘要保存失败：{}", e),
    }
}

#[tauri::command]
pub async fn send_message(
    app: AppHandle,
    state: State<'_, AppState>,
    conversation_id: String,
    turn_id: String,
    text: String,
    attachments: Option<Vec<String>>,
) -> Result<(), String> {
    let atts = attachments.unwrap_or_default();
    let has_image = !atts.is_empty();

    let (model, provider_id) = {
        let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
        let slot = if has_image {
            cfg.vision.current().cloned().or_else(|| cfg.chat.current().cloned())
        } else {
            cfg.chat.current().cloned()
        }
        .ok_or_else(|| "还没有配置对话模型".to_string())?;
        (slot.model.clone(), slot.provider_id.clone())
    };
    let p = find_provider(&state, &provider_id)?;
    let base_url = p.base_url;
    let api_key = p.api_key;

    // 目标若是插件，先按需拉起它的 sidecar（懒启动）
    ensure_plugin_ready(&app, &state, &provider_id, &model).await?;

    // 系统提示词与历史都取自当前会话（按轮次构造，排除正在生成的这一轮）
    let (system_prompt, prior) = {
        let convs = state.conversations.lock().unwrap_or_else(|e| e.into_inner());
        let c = convs
            .iter()
            .find(|x| x.id == conversation_id)
            .ok_or_else(|| "会话不存在".to_string())?;
        (c.system_prompt.clone(), build_prior(c, Some(&turn_id)))
    };

    let mut messages: Vec<Json> = prior;

    if !system_prompt.trim().is_empty() {
        messages.insert(0, serde_json::json!({"role": "system", "content": system_prompt}));
    }
    let content: Json = if atts.is_empty() {
        serde_json::json!(text)
    } else {
        let mut parts = vec![serde_json::json!({"type": "text", "text": text})];
        for a in &atts {
            parts.push(serde_json::json!({"type": "image_url", "image_url": {"url": a}}));
        }
        serde_json::json!(parts)
    };
    messages.push(serde_json::json!({"role": "user", "content": content}));

    let conversations = state.conversations.clone();
    let app2 = app.clone();
    let cancel = state.cancel.clone();

    tauri::async_runtime::spawn(async move {
        match agent::run_conversation(
            &app2,
            &conversation_id,
            // agent 步骤后端直写的定位键（#4）
            Some(&turn_id),
            &base_url,
            &api_key,
            &model,
            messages,
            atts.clone(),
            // 顶层会话：流式 + 前端事件照常
            false,
            cancel,
        )
        .await
        {
            Ok(o) => {
                // 统一写入第 3 层产出（正文 + 用量）。第 1 层在 create_turn 时已落库。
                {
                    let mut convs = conversations.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(c) = convs.iter_mut().find(|x| x.id == conversation_id) {
                        if let Some(t) = c.turns.iter_mut().find(|x| x.id == turn_id) {
                            for n in &o.rounds {
                                t.outs.push(store::Out {
                                    kind: "text".to_string(),
                                    text: Some(n.text.clone()),
                                    media: None,
                                    usage: None,
                                    error: None,
                                    round: Some(n.round),
                                    thinking: n.thinking.clone(),
                                });
                            }
                            t.outs.push(store::Out {
                                kind: "text".to_string(),
                                text: Some(o.final_text),
                                media: None,
                                usage: Some(serde_json::json!({
                                    "elapsedMs": o.usage.elapsed_ms,
                                    "promptTokens": o.usage.prompt_tokens,
                                    "completionTokens": o.usage.completion_tokens,
                                    "totalTokens": o.usage.total_tokens,
                                })),
                                error: None,
                                round: Some(o.rounds.len() as u32 + 1),
                                thinking: if o.final_thinking.trim().is_empty() {
                                    None
                                } else {
                                    Some(o.final_thinking.clone())
                                },
                            });
                        }
                        c.updated_at = store::now_ms();
                    }
                }
                let snapshot = conversations.lock().unwrap_or_else(|e| e.into_inner()).clone();
                let _ = store::save_all(&app2, &snapshot);
                let _ = app2.emit("chat://done", ());
                // 本轮写完后判断是否该压缩早期轮次（阶段 2）。
                // 放在回包之后，不占用本次请求的等待时间；失败也不影响对话。
                maybe_compress(
                    &app2,
                    &conversations,
                    &conversation_id,
                    &base_url,
                    &api_key,
                    &model,
                )
                .await;
            }
            Err(e) => {
                // 失败也作为第 3 层产出落库，保证「显示过的」都有记录
                {
                    let mut convs = conversations.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(c) = convs.iter_mut().find(|x| x.id == conversation_id) {
                        if let Some(t) = c.turns.iter_mut().find(|x| x.id == turn_id) {
                            t.outs.push(store::Out {
                                kind: "error".to_string(),
                                text: None,
                                media: None,
                                usage: None,
                                error: Some(e.clone()),
                                round: None,
                                thinking: None,
                            });
                        }
                        c.updated_at = store::now_ms();
                    }
                }
                let snapshot = conversations.lock().unwrap_or_else(|e| e.into_inner()).clone();
                let _ = store::save_all(&app2, &snapshot);
                let _ = app2.emit("chat://error", e);
            }
        }
    });

    Ok(())
}

/// "再次生成"：拿最后一条用户消息重跑一次，替换掉上次的回复。
/// 历史里保留那条用户消息，只把它之后的回复删掉再重新生成。
#[tauri::command]
pub async fn regenerate_chat(
    app: AppHandle,
    state: State<'_, AppState>,
    conversation_id: String,
) -> Result<(), String> {
    let (model, provider_id) = {
        let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
        let slot = cfg
            .chat
            .current()
            .cloned()
            .ok_or_else(|| "还没有配置对话模型".to_string())?;
        (slot.model.clone(), slot.provider_id.clone())
    };
    let p = find_provider(&state, &provider_id)?;
    let base_url = p.base_url;
    let api_key = p.api_key;

    ensure_plugin_ready(&app, &state, &provider_id, &model).await?;

    // 取最后一轮：保留它的第 1 层（用户输入），清空第 2 层过程与第 3 层产出后重跑。
    // 不再用数组截断，因此不会出现过程记录跨轮累积、或产出漂到输入之前的情况。
    let (system_prompt, prior, user_text, user_atts, turn_id) = {
        let mut convs = state.conversations.lock().unwrap_or_else(|e| e.into_inner());
        let c = convs
            .iter_mut()
            .find(|x| x.id == conversation_id)
            .ok_or_else(|| "会话不存在".to_string())?;
        let t = c
            .turns
            .last_mut()
            .ok_or_else(|| "还没有可重新生成的消息".to_string())?;
        let turn_id = t.id.clone();
        // 重放必须用**实际发给模型**的文本（技能展开/引用注入后，sent_text）；
        // 记录里的 user.text 是用户原文（/技能 触发词、或纯附件时的空串）——
        // 拿它重放，技能轮是字面量、附件轮是空串，模型就会答非所问（真机反馈）。
        // 旧数据无 sent_text 或为空 → 回退 text。
        let user_text = t
            .user
            .sent_text
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| t.user.text.clone());
        let user_atts = t.user.images.clone();
        t.process = store::Process::default();
        t.outs.clear();
        // 历史 = 除这一轮之外的所有轮次（该轮的用户输入在下面单独补上）
        let prior = build_prior(c, Some(&turn_id));
        (c.system_prompt.clone(), prior, user_text, user_atts, turn_id)
    };

    let mut messages: Vec<Json> = prior;
    // 补上本轮的用户输入（build_prior 已排除这一轮）；带图时重建为多模态内容
    if let Some(imgs) = user_atts.as_ref() {
        if !imgs.is_empty() {
            let mut parts = vec![serde_json::json!({"type": "text", "text": user_text})];
            for a in imgs {
                parts.push(serde_json::json!({"type": "image_url", "image_url": {"url": a}}));
            }
            messages.push(serde_json::json!({"role": "user", "content": parts}));
        } else {
            messages.push(serde_json::json!({"role": "user", "content": user_text}));
        }
    } else {
        messages.push(serde_json::json!({"role": "user", "content": user_text}));
    }
    if !system_prompt.trim().is_empty() {
        messages.insert(0, serde_json::json!({"role": "system", "content": system_prompt}));
    }

    let conversations = state.conversations.clone();
    let app2 = app.clone();
    let cancel = state.cancel.clone();

    tauri::async_runtime::spawn(async move {
        match agent::run_conversation(
            &app2,
            &conversation_id,
            // agent 步骤后端直写的定位键（#4）
            Some(&turn_id),
            &base_url,
            &api_key,
            &model,
            messages,
            user_atts.clone().unwrap_or_default(),
            // 顶层会话：流式 + 前端事件照常
            false,
            cancel,
        )
        .await
        {
            Ok(o) => {
                // 与 send_message 完全同一条写入路径：正文 + 用量进第 3 层
                {
                    let mut convs = conversations.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(c) = convs.iter_mut().find(|x| x.id == conversation_id) {
                        if let Some(t) = c.turns.iter_mut().find(|x| x.id == turn_id) {
                            for n in &o.rounds {
                                t.outs.push(store::Out {
                                    kind: "text".to_string(),
                                    text: Some(n.text.clone()),
                                    media: None,
                                    usage: None,
                                    error: None,
                                    round: Some(n.round),
                                    thinking: n.thinking.clone(),
                                });
                            }
                            t.outs.push(store::Out {
                                kind: "text".to_string(),
                                text: Some(o.final_text),
                                media: None,
                                usage: Some(serde_json::json!({
                                    "elapsedMs": o.usage.elapsed_ms,
                                    "promptTokens": o.usage.prompt_tokens,
                                    "completionTokens": o.usage.completion_tokens,
                                    "totalTokens": o.usage.total_tokens,
                                })),
                                error: None,
                                round: Some(o.rounds.len() as u32 + 1),
                                thinking: if o.final_thinking.trim().is_empty() {
                                    None
                                } else {
                                    Some(o.final_thinking.clone())
                                },
                            });
                        }
                        c.updated_at = store::now_ms();
                    }
                }
                let snapshot = conversations.lock().unwrap_or_else(|e| e.into_inner()).clone();
                let _ = store::save_all(&app2, &snapshot);
                let _ = app2.emit("chat://done", ());
            }
            Err(e) => {
                {
                    let mut convs = conversations.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(c) = convs.iter_mut().find(|x| x.id == conversation_id) {
                        if let Some(t) = c.turns.iter_mut().find(|x| x.id == turn_id) {
                            t.outs.push(store::Out {
                                kind: "error".to_string(),
                                text: None,
                                media: None,
                                usage: None,
                                error: Some(e.clone()),
                                round: None,
                                thinking: None,
                            });
                        }
                        c.updated_at = store::now_ms();
                    }
                }
                let snapshot = conversations.lock().unwrap_or_else(|e| e.into_inner()).clone();
                let _ = store::save_all(&app2, &snapshot);
                let _ = app2.emit("chat://error", e);
            }
        }
    });

    Ok(())
}


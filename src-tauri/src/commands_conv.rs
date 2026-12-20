//! 会话与轮次的读写命令（Turn 三层体块的四个写入入口）。
//!
//! 从 `lib.rs` 拆出（计划见 `docs/巨石文件拆分计划.md`）。
//! 本轮只做搬运：位置变了，逻辑一行未改。

use serde_json::Value as Json;
use tauri::{AppHandle, State};

use crate::store::Conversation;
use crate::{config, store, AppState};

// ---------- 会话管理 ----------

#[tauri::command]
pub fn list_conversations(state: State<'_, AppState>) -> Vec<Conversation> {
    state.conversations.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

#[tauri::command]
pub async fn create_conversation(
    app: AppHandle,
    state: State<'_, AppState>,
    title: Option<String>,
    system_prompt: Option<String>,
) -> Result<Conversation, String> {
    let mut c = Conversation::default();
    if let Some(t) = title {
        if !t.trim().is_empty() {
            c.title = t;
        }
    }
    if let Some(s) = system_prompt {
        c.system_prompt = s;
    }

    {
        let mut convs = state.conversations.lock().unwrap_or_else(|e| e.into_inner());
        convs.push(c.clone());
    }
    let snapshot = state.conversations.lock().unwrap_or_else(|e| e.into_inner()).clone();
    store::save_all(&app, &snapshot).map_err(|e| e.to_string())?;
    Ok(c)
}

#[tauri::command]
pub async fn update_conversation(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    title: Option<String>,
    system_prompt: Option<String>,
) -> Result<(), String> {
    {
        let mut convs = state.conversations.lock().unwrap_or_else(|e| e.into_inner());
        let c = convs
            .iter_mut()
            .find(|x| x.id == id)
            .ok_or_else(|| "会话不存在".to_string())?;
        if let Some(t) = title {
            c.title = t;
        }
        if let Some(s) = system_prompt {
            c.system_prompt = s;
        }
        c.updated_at = store::now_ms();
    }
    let snapshot = state.conversations.lock().unwrap_or_else(|e| e.into_inner()).clone();
    store::save_all(&app, &snapshot).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn delete_conversation(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<(), String> {
    {
        let mut convs = state.conversations.lock().unwrap_or_else(|e| e.into_inner());
        // 级联删除（§16.2）：删父会话时同时删全部子会话——否则孤儿堆积
        let child_ids: Vec<String> = convs
            .iter()
            .filter(|x| x.parent_id.as_deref() == Some(id.as_str()))
            .map(|x| x.id.clone())
            .collect();
        convs.retain(|x| x.id != id && !child_ids.contains(&x.id));
    }
    let snapshot = state.conversations.lock().unwrap_or_else(|e| e.into_inner()).clone();
    store::save_all(&app, &snapshot).map_err(|e| e.to_string())
}

/// 清理已完成的子会话（§16.2）：删除所有**非 Running** 的子任务。
/// 正在运行的子任务不删（后台还在写库，删了会数据竞争）。
#[tauri::command]
pub async fn cleanup_child_sessions(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<usize, String> {
    let running: Vec<String> = {
        let reg = state.spawns.lock().unwrap_or_else(|e| e.into_inner());
        reg.iter()
            .filter(|(_, e)| {
                matches!(
                    *e.status.lock().unwrap_or_else(|e2| e2.into_inner()),
                    crate::agent::SpawnStatus::Running
                )
            })
            .map(|(k, _)| k.clone())
            .collect()
    };
    let removed = {
        let mut convs = state.conversations.lock().unwrap_or_else(|e| e.into_inner());
        let before = convs.len();
        convs.retain(|x| x.parent_id.is_none() || running.contains(&x.id));
        before - convs.len()
    };
    if removed > 0 {
        let snapshot = state.conversations.lock().unwrap_or_else(|e| e.into_inner()).clone();
        store::save_all(&app, &snapshot).map_err(|e| e.to_string())?;
    }
    Ok(removed)
}

#[tauri::command]
pub async fn clear_conversation(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<(), String> {
    {
        let mut convs = state.conversations.lock().unwrap_or_else(|e| e.into_inner());
        let c = convs
            .iter_mut()
            .find(|x| x.id == id)
            .ok_or_else(|| "会话不存在".to_string())?;
        // 切断上下文：早于此刻的轮次不再发给模型。记录本身保留（便于导出知识库），
        // 取代旧的 divider 消息——不再往消息流里插标记，顺序不再依赖数组位置。
        c.context_cleared_at = Some(store::now_ms());
        c.updated_at = store::now_ms();
    }
    let snapshot = state.conversations.lock().unwrap_or_else(|e| e.into_inner()).clone();
    store::save_all(&app, &snapshot).map_err(|e| e.to_string())
}

/// 放弃当前会话的执行计划（P1 计划工具组，方案 §8.9）：**整体移除**。
///
/// 与「把待办逐条标 cancelled」（模型侧粒度，update_todo 已覆盖）是两回事：
/// 整体删除是用户的决定，只从这里走。幂等：本来就没有计划时静默成功。
#[tauri::command]
pub async fn clear_plan(
    app: AppHandle,
    state: State<'_, AppState>,
    conversation_id: String,
) -> Result<(), String> {
    {
        let mut convs = state.conversations.lock().unwrap_or_else(|e| e.into_inner());
        let Some(c) = convs.iter_mut().find(|x| x.id == conversation_id) else {
            return Err("会话不存在".to_string());
        };
        if c.plan.is_none() {
            return Ok(());
        }
        c.plan = None;
        c.updated_at = store::now_ms();
    }
    let snapshot = state.conversations.lock().unwrap_or_else(|e| e.into_inner()).clone();
    store::save_all(&app, &snapshot).map_err(|e| e.to_string())?;
    // plan 传 None：前端卡片随之消失
    crate::events::emit_plan_update(&app, &conversation_id, None);
    Ok(())
}

// ---------------------------------------------------------------------------
// 统一的轮次写入入口：所有模式（对话 / Agent / 绘图 / 视频）共用同一条保存流程，
// 一律按 turn_id 定点写入对应层，不再按数组位置 append，因此顺序由结构保证。
// ---------------------------------------------------------------------------

/// 第 1 步：开一轮（写第 1 层用户输入），返回 turn_id。
#[tauri::command]
pub async fn create_turn(
    app: AppHandle,
    state: State<'_, AppState>,
    conversation_id: String,
    mode: String,
    text: String,
    images: Option<Vec<String>>,
    params: Option<Json>,
    attachments: Option<Vec<crate::store::TurnAttachment>>,
    sent_text: Option<String>,
) -> Result<String, String> {
    let turn_id;
    {
        let mut convs = state.conversations.lock().unwrap_or_else(|e| e.into_inner());
        let n = convs.len();
        let c = convs
            .iter_mut()
            .find(|x| x.id == conversation_id)
            .ok_or_else(|| {
                config::log_line(
                    &app,
                    &format!("create_turn: 会话不存在 {}（内存里共 {} 条）", conversation_id, n),
                );
                "会话不存在".to_string()
            })?;
        let t = store::Turn {
            id: store::new_id("t"),
            created_at: store::now_ms(),
            mode: mode.clone(),
            user: store::TurnUser {
                text: text.clone(),
                images,
                mode,
                params,
                attachments,
                sent_text,
            },
            process: store::Process::default(),
            outs: Vec::new(),
        };
        turn_id = t.id.clone();
        if c.title == "新对话" {
            let tt: String = text.chars().take(16).collect();
            if !tt.is_empty() {
                c.title = tt;
            }
        }
        c.turns.push(t);
        c.updated_at = store::now_ms();
    }
    let snapshot = state.conversations.lock().unwrap_or_else(|e| e.into_inner()).clone();
    store::save_all(&app, &snapshot).map_err(|e| {
        config::log_line(&app, &format!("create_turn: 保存失败 {}", e));
        e.to_string()
    })?;
    Ok(turn_id)
}

/// 第 2 步：写第 2 层过程步骤。start 阶段新增，其余阶段回填同名的那条 start。
#[tauri::command]
pub async fn append_step(
    app: AppHandle,
    state: State<'_, AppState>,
    conversation_id: String,
    turn_id: String,
    step: Json,
) -> Result<(), String> {
    let s: store::Step = serde_json::from_value(step).unwrap_or(store::Step {
        id: String::new(),
        name: String::new(),
        source: "manual".to_string(),
        phase: "done".to_string(),
        ms: None,
        args: None,
        result: None,
        error: None,
        round: None,
    });
    {
        let mut convs = state.conversations.lock().unwrap_or_else(|e| e.into_inner());
        let c = convs
            .iter_mut()
            .find(|x| x.id == conversation_id)
            .ok_or_else(|| "会话不存在".to_string())?;
        let t = c
            .turns
            .iter_mut()
            .find(|x| x.id == turn_id)
            .ok_or_else(|| "轮次不存在".to_string())?;
        // 与前端 pushStep 完全一致的语义：每个阶段各占一行（start / uploaded / done / error）。
        // 不再按来源折叠——两种模式共用同一套展示规则。
        // generate_* 的「工具级」去重由前端负责，后端收到的就是最终要存的条目。
        t.process.steps.push(s);
        c.updated_at = store::now_ms();
    }
    let snapshot = state.conversations.lock().unwrap_or_else(|e| e.into_inner()).clone();
    store::save_all(&app, &snapshot).map_err(|e| e.to_string())
}

/// 第 3 步：写第 3 层产出（正文 / 图片 / 视频 / 错误），按产出顺序追加。
#[tauri::command]
pub async fn add_out(
    app: AppHandle,
    state: State<'_, AppState>,
    conversation_id: String,
    turn_id: String,
    out: Json,
) -> Result<(), String> {
    let o: store::Out = serde_json::from_value(out).unwrap_or(store::Out {
        kind: "text".to_string(),
        text: None,
        media: None,
        usage: None,
        error: None,
        round: None,
        thinking: None,
    });
    {
        let mut convs = state.conversations.lock().unwrap_or_else(|e| e.into_inner());
        let c = convs
            .iter_mut()
            .find(|x| x.id == conversation_id)
            .ok_or_else(|| "会话不存在".to_string())?;
        let t = c
            .turns
            .iter_mut()
            .find(|x| x.id == turn_id)
            .ok_or_else(|| "轮次不存在".to_string())?;
        t.outs.push(o);
        c.updated_at = store::now_ms();
    }
    let snapshot = state.conversations.lock().unwrap_or_else(|e| e.into_inner()).clone();
    store::save_all(&app, &snapshot).map_err(|e| e.to_string())
}

/// 第 4 步：收尾（记录本轮过程总耗时）。
#[tauri::command]
pub async fn finalize_turn(
    app: AppHandle,
    state: State<'_, AppState>,
    conversation_id: String,
    turn_id: String,
    total_ms: u64,
) -> Result<(), String> {
    {
        let mut convs = state.conversations.lock().unwrap_or_else(|e| e.into_inner());
        let c = convs
            .iter_mut()
            .find(|x| x.id == conversation_id)
            .ok_or_else(|| "会话不存在".to_string())?;
        let t = c
            .turns
            .iter_mut()
            .find(|x| x.id == turn_id)
            .ok_or_else(|| "轮次不存在".to_string())?;
        t.process.total_ms = total_ms;
        c.updated_at = store::now_ms();
    }
    let snapshot = state.conversations.lock().unwrap_or_else(|e| e.into_inner()).clone();
    store::save_all(&app, &snapshot).map_err(|e| e.to_string())
}

/// 重新生成前的定点重置：只清这一轮的第 2、3 层，第 1 层用户输入原样保留。
#[tauri::command]
pub async fn reset_turn(
    app: AppHandle,
    state: State<'_, AppState>,
    conversation_id: String,
    turn_id: String,
) -> Result<(), String> {
    {
        let mut convs = state.conversations.lock().unwrap_or_else(|e| e.into_inner());
        let c = convs
            .iter_mut()
            .find(|x| x.id == conversation_id)
            .ok_or_else(|| "会话不存在".to_string())?;
        let t = c
            .turns
            .iter_mut()
            .find(|x| x.id == turn_id)
            .ok_or_else(|| "轮次不存在".to_string())?;
        t.process = store::Process::default();
        t.outs.clear();
        c.updated_at = store::now_ms();
    }
    let snapshot = state.conversations.lock().unwrap_or_else(|e| e.into_inner()).clone();
    store::save_all(&app, &snapshot).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn clear_history(state: State<'_, AppState>) {
    state.history.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

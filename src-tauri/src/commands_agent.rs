//! Agent 相关的命令：工具清单、逐项运行参数、审批答复。
//!
//! 工具**逻辑**在 `agent.rs`，这里只是命令层。
//! 从 `lib.rs` 拆出（计划见 `docs/巨石文件拆分计划.md`）。

use serde_json::{json, Value as Json};
use std::collections::HashMap;
use tauri::{AppHandle, State};

use crate::{agent, config, plugin, tools, AppState};

/// 前端对某次审批请求的答复：允许 / 拒绝 / 本会话内允许（会话级工具放行设计）。
/// `ok && grant_session` 时把该工具记进**会话树根**的放行集——同树内（含子会话）
/// 后续调用不再询问；重启即清零。
#[tauri::command]
pub fn approve_tool(state: State<'_, AppState>, id: String, ok: bool, grant_session: bool) {
    let pending = state
        .approvals
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&id);
    if let Some(p) = pending {
        if ok && grant_session {
            let key = format!("{}/{}", p.source, p.name);
            state
                .conv_tool_grants
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(p.root_conv)
                .or_default()
                .insert(key);
        }
        let _ = p.tx.send(ok);
    }
}

/// 撤销某会话（树）的全部工具放行：恢复逐次询问。
#[tauri::command]
pub fn revoke_tool_grants(state: State<'_, AppState>, conv_id: String) {
    let root = agent::root_conv_id(&state, &conv_id);
    state
        .conv_tool_grants
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&root);
}

/// 列出某会话（树）已放行的工具键（"source/name"）——前端徽标与撤销入口用。
#[tauri::command]
pub fn list_tool_grants(state: State<'_, AppState>, conv_id: String) -> Vec<String> {
    let root = agent::root_conv_id(&state, &conv_id);
    state
        .conv_tool_grants
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&root)
        .map(|set| {
            let mut v: Vec<String> = set.iter().cloned().collect();
            v.sort();
            v
        })
        .unwrap_or_default()
}

/// 请求**停止当前这一轮生成**。
///
/// 只是置一个标志（见 `AppState.cancel`）—— 真正的中断发生在流式读取 / agent 轮次 /
/// 工具调用的检查点上。已生成的内容**照常收尾落库**，用户能看到"生成到哪儿了"。
/// 工具第二批起子会话各持独立 cancel 标志（stop_session 用），这里扇出同时置位，
/// 保住 §10.5 的「点停止 = 父子一起停」。
#[tauri::command]
pub fn cancel_turn(state: State<'_, AppState>) {
    state
        .cancel
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let reg = state.spawns.lock().unwrap_or_else(|e| e.into_inner());
    for e in reg.values() {
        e.cancel
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

/// 交互卡片的用户答复回传（工具第二批）：present_interactive 的前端卡片凭
/// start 步骤参数里的 present_id 调这个。一次性语义：sender 取走即销毁，
/// 重复回传 / 超时后回传 / 未知 id 一律得到「已失效」。answer=None 表示取消。
#[tauri::command]
pub fn resolve_interactive(
    state: State<'_, AppState>,
    present_id: String,
    answer: Option<String>,
) -> Result<(), String> {
    let tx = state
        .presents
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&present_id)
        .ok_or("该卡片已失效（已答复、已超时或会话已结束）")?;
    tx.send(answer)
        .map_err(|_| "卡片已无人等待（会话已结束）".to_string())
}

/// 列出全部可用工具（内置 + 插件声明的），给设置页「工具」模块用。
/// 注意：这里**不**过滤未启用插件——界面要把它显示出来（标注未生效），用户才知道为什么工具没出现。
#[tauri::command]
pub fn list_tools(state: State<'_, AppState>) -> Vec<agent::ToolInfo> {
    let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut out: Vec<agent::ToolInfo> = Vec::new();

    // 内置与插件的工具已统一成同一份 ToolSpec，这里只需一个循环。
    // 注意：不过滤未启用插件——界面要把它显示出来（标注未生效），用户才知道为什么工具没出现。
    let host = state.plugins.lock().unwrap_or_else(|e| e.into_inner());
    let (plugin_specs, _route) = plugin::collect_tools(&host.plugins);
    for spec in plugin_specs.into_iter().chain(tools::builtin_tool_specs()) {
        let disabled = cfg.disabled_tools.iter().any(|n| n == &spec.name);
        let (source, source_name, plugin_enabled) = match &spec.origin {
            tools::ToolOrigin::Builtin => ("builtin".to_string(), "内置".to_string(), true),
            tools::ToolOrigin::Plugin(id) => {
                let p = host.plugins.iter().find(|x| x.manifest.id == *id);
                (
                    plugin::provider_id_of(id),
                    p.map(|x| x.manifest.name.clone()).unwrap_or_default(),
                    p.map(|x| x.manifest.enabled).unwrap_or(false),
                )
            }
        };
        let key = config::tool_key(&source, &spec.name);
        // 核心兜底字段在前，插件自己声明的在后；同 key 时以插件声明为准（它能覆盖默认 hint）
        let mut config_ui = agent::core_tool_fields();
        for f in &spec.config_ui {
            if let Some(x) = config_ui.iter_mut().find(|y| y.key == f.key) {
                *x = f.clone();
            } else {
                config_ui.push(f.clone());
            }
        }
        let mut config = cfg.tool_cfg.get(&key).cloned().unwrap_or_default();
        // 让设置页的「调用前征求确认」开关显示真实生效值：
        // 未显式配置时，运行时按内置默认判定（read_file / read_clipboard 默认需审批），
        // 但开关读的是 config 里有没有这个键——缺省会显示成"关"，与实际上"每次都问"不一致。
        // 故当它缺省且默认应为开时，注入 true，使显示与行为对齐。
        if agent::default_requires_approval(&spec.name) {
            config
                .entry("require_approval".to_string())
                .or_insert_with(|| json!(true));
        }
        out.push(agent::ToolInfo {
            name: spec.name,
            description: spec.description,
            parameters: spec.parameters,
            source,
            source_name,
            plugin_enabled,
            disabled,
            active: plugin_enabled && cfg.agent.enabled && !disabled,
            key,
            config_ui,
            config,
        });
    }

    out
}

/// 保存某个工具的运行参数。传进来的值整体覆盖该工具原来的配置。
#[tauri::command]
pub fn set_tool_config(
    app: AppHandle,
    state: State<'_, AppState>,
    key: String,
    values: HashMap<String, Json>,
) -> Result<(), String> {
    let mut cfg = state.config.lock().unwrap_or_else(|e| e.into_inner()).clone();
    cfg.tool_cfg.insert(key, values);
    config::save(&app, &cfg, "set_tool_config").map_err(|e| e.to_string())?;
    *state.config.lock().unwrap_or_else(|e| e.into_inner()) = cfg;
    Ok(())
}


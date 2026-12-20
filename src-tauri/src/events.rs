//! 推给前端的事件封装。
//!
//! 从 `lib.rs` 拆出（计划见 `docs/巨石文件拆分计划.md`）。
//! 三条通道各自只暴露一个函数，调用方不必知道事件名与载荷形状——
//! 这正是当年把 `chat://tool` / `gen://step` 合并成 `step://event` 时的初衷，
//! 把封装收在一处，才不会再有人绕过它直接 `app.emit`。
//!
//! 本轮只做搬运：位置变了，逻辑一行未改。

use serde_json::{json, Value as Json};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter};

use crate::plugin;


/// 把当前全部插件的运行状态推给前端（懒启动 / 手动启停 / 扫描后都会触发），
/// 让设置页实时刷新，不必每次进设置都重新扫描。
pub(crate) fn emit_plugin_status(app: &AppHandle, host: &Arc<Mutex<plugin::PluginHost>>) {
    let st = host.lock().unwrap_or_else(|e| e.into_inner()).status();
    emit_plugin_status_with(app, st);
}

/// 推送**已算好**的插件状态：调用方手上已经有 `status()` 的结果时用这个，
/// 不要为了推送再算一遍 `status()`（它要给每个插件读目录 + 探端口）。
/// 以前这里有一处直接 `app.emit` 绕过封装，现在统一走这一条路。
pub(crate) fn emit_plugin_status_with(app: &AppHandle, st: Vec<plugin::PluginStatus>) {
    let _ = app.emit("plugin://status", st);
}

/// 统一的「过程步骤」事件。
///
/// 以前是两条通道：Agent 工具调用走 `chat://tool`、手动生图/生视频走 `gen://step`，
/// 前端要订阅两个事件、还得各自做一次转换。现在合成**一条** `step://event`，
/// 用 `source`（`agent` / `manual`）区分来源——与存档里 `Step.source` 是同一套语义。
pub(crate) fn emit_step(app: &AppHandle, phase: &str, name: &str, source: &str, extra: Json) {
    let mut payload = json!({ "phase": phase, "name": name, "source": source });
    if let (Some(dst), Some(src)) = (payload.as_object_mut(), extra.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    let _ = app.emit("step://event", payload);
}

/// 统一的「媒体产出」事件：生图、生视频的产出都走这一条。
/// 以前生图走 `chat://media`、生视频走 `video://result`，前端要分别订阅两个事件；
/// 现在合成**一条** `media://result`，用 `kind`（url / b64 / raw / task）区分。
/// media_type：`image` / `video`（前端据此决定落到第 3 层的哪一种产出）
pub(crate) fn emit_media(app: &AppHandle, media_type: &str, media: Json) {
    let mut payload = json!({ "media_type": media_type });
    if let (Some(dst), Some(src)) = (payload.as_object_mut(), media.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    let _ = app.emit("media://result", payload);
}

/// 计划更新（P1 计划工具组）：`create_plan` / `update_todo` 改动后推送，
/// 前端计划卡据此实时刷新。载荷带 `conversation_id`，防止并开多窗时串台。
/// `plan` 传 `None` 表示计划被整体放弃（clear_plan），卡片随之消失（§8.9）。
pub(crate) fn emit_plan_update(app: &AppHandle, conv_id: &str, plan: Option<&crate::store::Plan>) {
    let _ = app.emit("plan://update", json!({ "conversation_id": conv_id, "plan": plan }));
}


/// 子会话状态变化（P2b，§14.4）：running/done/failed，前端子任务徽章据此刷新。
pub(crate) fn emit_child_state(app: &AppHandle, conv_id: &str, state: &str) {
    let _ = app.emit("child://state", json!({ "conversation_id": conv_id, "state": state }));
}

/// 工作空间内容被改动（write_file / edit_file / 生图落盘 / 附件保存等）：
/// 文件管理器监听它自动刷新目录树（展开状态由前端保持，不会折叠）。
pub(crate) fn emit_ws_mutated(app: &AppHandle) {
    let _ = app.emit("ws://mutated", ());
}

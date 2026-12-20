//! 媒体生成：能力槽解析、参考图与图床、生图与生视频。
//!
//! 从 `lib.rs` 拆出（计划见 `docs/巨石文件拆分计划.md`）。
//! 手动链路与 Agent 内置工具共用这里的 `do_generate_*`，
//! 保证"手动生图"与"模型自主生图"行为一致。
//!
//! 本轮只做搬运：位置变了，逻辑一行未改。

use base64::Engine;
use serde_json::{json, Value as Json};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::config::ImageHostConfig;
use crate::{config, ensure_plugin_ready, events, plugin, provider, tools, AppState};

/// 一个能力槽解析出来的完整调用信息
pub struct EndpointInfo {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub endpoint: Option<String>,
    pub params: Option<String>,
    pub provider_id: String,
}

/// 把参考图统一解析为公网可访问的 URL：
/// - 已是 http(s) URL：原样返回（调用方不应对其调上传）；
/// - data URL / 本地路径：经设置里的公网图床上传，拿到 https URL；
/// - 图床未配置：原样返回（下游接口若不支持 data URL 会自行报错）。
/// Agnes 视频要求参考图是公网 URL（见 docs/agens.txt），本地 data URL 不被接受。
/// 图床由调用方**按生效模式**解析后显式传入（None = 本次不使用图床），本函数不再自行查全局配置。
/// 返回 `(解析后的图, 本次是否真的调用了图床)`——后者是"是否使用图床"的唯一事实依据。
pub(crate) async fn resolve_reference_images(
    app: &AppHandle,
    host: Option<&ImageHostConfig>,
    imgs: Vec<String>,
) -> Result<(Vec<String>, bool), String> {
    // 已是公网 URL 的不需要上传
    let pending: Vec<String> = imgs
        .iter()
        .filter(|s| !s.starts_with("http://") && !s.starts_with("https://"))
        .cloned()
        .collect();
    // 没有图 / 全是公网 URL → 无需上传，不调用图床
    if pending.is_empty() {
        return Ok((imgs, false));
    }
    // 该模式未启用图床或无可用图床 → 原样直传，不调用图床
    let Some(host) = host else {
        return Ok((imgs, false));
    };
    // 真的要上传：调用内置工具 upload_image（它会产生自己的 start/done 步骤记录）。
    // 这里直接调工具函数而非经 run_builtin 分发——后者是单个 async fn 含全部分支，
    // 从本函数调用会让编译器看到"上传→生图/生视频→回到本函数"的异步递归环。
    let args = json!({ "images": pending, "host": host });
    let res = tools::upload_image_tool(app, &args).await;
    let Ok(v) = serde_json::from_str::<Json>(&res) else {
        return Ok((imgs, false));
    };
    if let Some(e) = v.get("error").and_then(|x| x.as_str()) {
        return Err(e.to_string());
    }
    let urls = v
        .get("urls")
        .and_then(|x| x.as_array())
        .cloned()
        .unwrap_or_default();
    if urls.len() != pending.len() {
        return Ok((imgs, false));
    }
    let mut map = std::collections::HashMap::new();
    for (i, p) in pending.iter().enumerate() {
        if let Some(u) = urls[i].as_str() {
            map.insert(p.clone(), u.to_string());
        }
    }
    let out = imgs
        .iter()
        .map(|s| map.get(s).cloned().unwrap_or_else(|| s.clone()))
        .collect::<Vec<_>>();
    Ok((out, true))
}

/// 把图片串（data URL 或公网 URL）压缩成可在 UI 提示栏安全展示的摘要，
/// 避免把整段 2MB base64 塞进事件 / 日志（手动链路提示栏 gen://step 用它）。
pub(crate) fn img_summary(s: &str) -> Json {
    if s.starts_with("data:") {
        let head = &s[..s.len().min(48)];
        json!({ "kind": "data", "preview": head, "len": s.len() })
    } else {
        let head = &s[..s.len().min(96)];
        json!({ "kind": "url", "preview": head })
    }
}

/// 从配置里取出某个能力槽对应的完整调用信息
pub(crate) fn pick_endpoint(
    cfg: &config::AppConfig,
    extra: &[config::ProviderConfig],
    cap: &config::Capability,
    what: &str,
) -> Result<EndpointInfo, String> {
    let s = cap
        .current()
        .cloned()
        .ok_or_else(|| format!("还没有配置{}模型", what))?;
    let p = cfg
        .providers
        .iter()
        .find(|x| x.id == s.provider_id)
        .or_else(|| extra.iter().find(|x| x.id == s.provider_id))
        .ok_or_else(|| "找不到对应的服务配置".to_string())?;
    Ok(EndpointInfo {
        base_url: p.base_url.clone(),
        api_key: p.api_key.clone(),
        model: s.model.clone(),
        endpoint: s.endpoint.clone(),
        params: s.params.clone(),
        provider_id: s.provider_id.clone(),
    })
}

#[tauri::command]
pub async fn list_models(base_url: String, api_key: String) -> Result<Vec<String>, String> {
    provider::list_models(&base_url, &api_key).await
}



/// 生成图片的公共实现：`generate_image` 命令与内置工具 `generate_image` **共用同一条路径**
/// （同一套绘画能力槽、同一套图床解析），保证"手动生图"与"模型自主生图"行为一致。
pub(crate) async fn do_generate_image(
    app: &AppHandle,
    prompt: &str,
    size: &str,
    images: Vec<String>,
    mode: config::MediaMode,
) -> Result<Json, String> {
    let state = app.state::<AppState>();
    let ep = {
        let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
        let extra = {
            let host = state.plugins.lock().unwrap_or_else(|e| e.into_inner());
            plugin::providers_of(&host.plugins)
        };
        pick_endpoint(&cfg, &extra, &cfg.image, "绘画")?
    };
    ensure_plugin_ready(app, &state, &ep.provider_id, &ep.model).await?;
    // 按**生效模式**取本次该用的图床（None = 该模式不使用图床 / 无可用图床），不再读全局开关
    let host = {
        let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
        config::image_host_for_mode(&cfg, mode)
    };
    // 手动链路提示栏：start（入参，图片只给摘要避免 2MB 串）
    events::emit_step(
        app,
        "start",
        "generate_image",
        "manual",
        json!({
            "prompt": prompt,
            "size": size,
            "images": images.iter().map(|s| img_summary(s)).collect::<Vec<_>>()
        }),
    );
    // 把整组参考图解析为公网 URL；真需要上传时会自动调用内置工具 upload_image（自带步骤记录），
    // 因此这里不再手写 uploaded 事件——"有没有那一步"就是"有没有用图床"的事实。
    let (imgs, _host_called) = resolve_reference_images(app, host.as_ref(), images).await?;
    // 内置工具的运行参数同样从 tool_cfg 读：留空 = 不限，与历来行为一致（几百秒的视频要能跑完）
    let limits = {
        let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
        cfg.tool_limits(&config::tool_key("builtin", "generate_image"))
    };
    let started = std::time::Instant::now();
    let res =
        provider::generate_image(&ep.base_url, &ep.api_key, &ep.model, prompt, size, &imgs, limits)
            .await;
    match &res {
        Ok(v) => {
            let kind = v.get("kind").and_then(|x| x.as_str()).unwrap_or("");
            let value = v.get("value").and_then(|x| x.as_str()).unwrap_or("");
            let summary = match kind {
                "url" => format!("图片已生成（url: {}）", value),
                "b64" => {
                    // 工作空间设定时，把生成的图片顺手落盘到 <工作空间>/images/，方便归档与后续引用。
                    // 落盘失败不应影响"生成成功"的返回，故全程 best-effort。
                    let ws = {
                        let st = app.state::<AppState>();
                        let cfg = st.config.lock().unwrap_or_else(|e| e.into_inner());
                        crate::file_io::output_dir_for(&*cfg, "image")
                    };
                    if let Some(dir) = ws {
                        let _ = std::fs::create_dir_all(&dir);
                        if let Ok(bytes) =
                            base64::engine::general_purpose::STANDARD.decode(value.trim())
                        {
                            let name = format!(
                                "img-{}.png",
                                chrono::Local::now().format("%Y%m%d-%H%M%S")
                            );
                            let _ = std::fs::write(dir.join(name), bytes);
                            crate::events::emit_ws_mutated(app);
                        }
                    }
                    format!("图片已生成（base64，长度 {}）", value.chars().count())
                }
                other => format!("图片已生成（类型：{}）", if other.is_empty() { "未知" } else { other }),
            };
            events::emit_step(
                app,
                "done",
                "generate_image",
                "manual",
                json!({ "result": summary, "ms": started.elapsed().as_millis() as u64 }),
            );
        }
        Err(e) => {
            events::emit_step(app, "error", "generate_image", "manual", json!({ "error": e }));
        }
    }
    res
}

#[tauri::command]
pub async fn generate_image(
    app: AppHandle,
    prompt: String,
    size: Option<String>,
    images: Option<Vec<String>>,
) -> Result<Json, String> {
    do_generate_image(
        &app,
        &prompt,
        &size.unwrap_or_else(|| "1024x1024".to_string()),
        images.unwrap_or_default(),
        config::MediaMode::Image,
    )
    .await
}

/// 合并两段 JSON 参数：后者覆盖前者
pub(crate) fn merge_params(base: Option<&str>, extra: Option<&str>) -> Result<Option<String>, String> {
    let mut out = serde_json::Map::new();

    for src in [base, extra] {
        if let Some(s) = src {
            let s = s.trim();
            if s.is_empty() {
                continue;
            }
            let v: serde_json::Value =
                serde_json::from_str(s).map_err(|e| format!("附加参数不是合法 JSON：{}", e))?;
            if let Some(obj) = v.as_object() {
                for (k, val) in obj {
                    out.insert(k.clone(), val.clone());
                }
            }
        }
    }

    if out.is_empty() {
        Ok(None)
    } else {
        Ok(Some(serde_json::Value::Object(out).to_string()))
    }
}

/// 生成视频的公共实现：`generate_video` 命令与内置工具 `generate_video` **共用同一条路径**
/// （同一套视频能力槽、同一套图床解析、同一套异步轮询），保证"手动生视频"与"模型自主生视频"行为一致。
/// 同步返回最终视频地址（公网 URL 或本地路径）；期间通过 video://progress / video://result 推送。
pub(crate) async fn do_generate_video(
    app: &AppHandle,
    prompt: &str,
    params: Option<&str>,
    images: &[String],
    first_frame: Option<&str>,
    last_frame: Option<&str>,
    media_mode: config::MediaMode,
) -> Result<String, String> {
    let state = app.state::<AppState>();
    let ep = {
        let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
        let extra = {
            let host = state.plugins.lock().unwrap_or_else(|e| e.into_inner());
            plugin::providers_of(&host.plugins)
        };
        pick_endpoint(&cfg, &extra, &cfg.video, "视频")?
    };
    ensure_plugin_ready(app, &state, &ep.provider_id, &ep.model).await?;
    // 按**生效模式**取本次该用的图床（None = 该模式不使用图床 / 无可用图床），不再读全局开关
    let host = {
        let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
        config::image_host_for_mode(&cfg, media_mode)
    };
    // 过程栏展示用：解析视频专属参数 + 模式标签（与图片工具三段式同构，但内容视频化，
    // 让"文生/参考生/首尾帧"一眼可辨，不再与生图同形）。标题仍用工具原名 generate_video。
    let mode = if first_frame.map(|s| !s.trim().is_empty()).unwrap_or(false)
        || last_frame.map(|s| !s.trim().is_empty()).unwrap_or(false)
    {
        "首尾帧"
    } else if !images.is_empty() {
        "参考生"
    } else {
        "文生"
    };
    // params 形如 {"size":"720P","seconds":"5"}（Agent 填）或 {"resolutionP":720,"ratio":"16:9","seconds":5}（界面填）
    let (size_disp, seconds_disp) = {
        let mut sz = String::new();
        let mut sec = String::new();
        if let Some(p) = params {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(p) {
                if let Some(s) = v
                    .get("size")
                    .or_else(|| v.get("resolutionP"))
                    .and_then(|x| x.as_str())
                {
                    sz = s.to_string();
                }
                if let Some(s) = v.get("seconds").and_then(|x| x.as_str()) {
                    sec = s.to_string();
                }
            }
        }
        (sz, sec)
    };
    // 手动链路提示栏：start（入参，图片只给摘要避免 2MB 串）
    events::emit_step(
        app,
        "start",
        "generate_video",
        "manual",
        json!({
            "prompt": prompt,
            "mode": mode,
            "size": if size_disp.is_empty() { serde_json::Value::Null } else { json!(size_disp) },
            "seconds": if seconds_disp.is_empty() { serde_json::Value::Null } else { json!(seconds_disp) },
            "images": images.iter().map(|s| img_summary(s)).collect::<Vec<_>>(),
            "first_frame": first_frame.map(|s| img_summary(s)),
            "last_frame": last_frame.map(|s| img_summary(s))
        }),
    );
    // 把整组参考图解析为公网 URL；真需要上传时自动调用内置工具 upload_image（自带步骤记录）。
    let (imgs, _called_imgs) = resolve_reference_images(app, host.as_ref(), images.to_vec()).await?;
    // 首尾帧同样必须是公网 URL：走同一条链路（该模式无可用图床则原样直传，服务端会报错提示）。
    let first = match first_frame {
        Some(f) if !f.trim().is_empty() => {
            resolve_reference_images(app, host.as_ref(), vec![f.to_string()])
                .await?
                .0
                .into_iter()
                .next()
        }
        _ => None,
    };
    let last = match last_frame {
        Some(f) if !f.trim().is_empty() => {
            resolve_reference_images(app, host.as_ref(), vec![f.to_string()])
                .await?
                .0
                .into_iter()
                .next()
        }
        _ => None,
    };
    // 注：不再手写 uploaded 事件——"是否用过图床"由 upload_image 工具步骤的有无来体现。
    let base_url = ep.base_url.clone();
    let api_key = ep.api_key.clone();
    let video_model = ep.model.clone();

    // 设置里的静态附加参数 + 界面上的动态参数（后者覆盖前者）
    let merged = merge_params(ep.params.as_deref(), params)?;

    // 整体计时起点：覆盖"提交请求 + 轮询 + 下载"全过程，供 done 步骤如实报耗时
    // （此前三条分支都没带 ms，前端渲染成 0ms）。
    let started = std::time::Instant::now();
    // 内置工具的运行参数：留空 = 不限，保证既有长视频任务不被默认限制打断
    let limits = {
        let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
        cfg.tool_limits(&config::tool_key("builtin", "generate_video"))
    };
    let v = provider::generate_video(
        &ep.base_url,
        &ep.api_key,
        &ep.model,
        prompt,
        ep.endpoint.as_deref(),
        merged.as_deref(),
        &imgs,
        first.as_deref(),
        last.as_deref(),
        limits,
    )
    .await?;
    let kind = v["kind"].as_str().unwrap_or("").to_string();

    if kind == "url" || kind == "b64" || kind == "raw" {
        let value = v["value"].as_str().unwrap_or_default().to_string();
        // 顺序关键：先记 done 再推结果。`video://result` 会触发前端收尾并清空当前轮次 id，
        // 若它先到，紧随的 done 会因"无活动轮次"被 pushStep 丢弃，导致过程里只剩 start。
        events::emit_step(
            app,
            "done",
            "generate_video",
            "manual",
            json!({
                "result": format!("视频已生成（{}: {}）", kind, value),
                "ms": started.elapsed().as_millis() as u64
            }),
        );
        events::emit_media(app, "video", v);
        return Ok(value);
    }

    if kind != "task" {
        return Err(format!("未识别的返回：{}", v));
    }

    let task_id = v["value"].as_str().unwrap_or_default().to_string();
    let _ = app.emit("video://progress", "已提交任务，等待生成…".to_string());

    let start = std::time::Instant::now();
    loop {
        // 用户设了总超时就按它截止；没设则一直轮询（与历来行为一致，几百秒的视频要能跑完）。
        // 用 `started`（整体计时）而非 `start`，因为它才是"这次调用总共花了多久"。
        if let Some(t) = limits.timeout {
            if started.elapsed() >= std::time::Duration::from_secs(t) {
                let msg = format!(
                    "视频生成超时：已等待 {} 秒仍未完成。可在设置页「工具 → generate_video」调大超时。",
                    t
                );
                events::emit_step(app, "error", "generate_video", "manual", json!({ "error": msg }));
                return Err(msg);
            }
        }
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;

        match provider::poll_video(&base_url, &api_key, &task_id, &video_model, limits).await {
            Ok(provider::PollOutcome::Done(url)) => {
                // 同样先记 done 再推结果（原因见上：结果与 done 的先后顺序决定记录能否留住）
                events::emit_step(
                    app,
                    "done",
                    "generate_video",
                    "manual",
                    json!({
                        "result": format!("视频已生成（url: {}）", url),
                        "ms": started.elapsed().as_millis() as u64
                    }),
                );
                events::emit_media(app, "video", json!({ "kind": "url", "value": url }));
                return Ok(url);
            }
            Ok(provider::PollOutcome::NeedContent) => {
                let _ = app.emit("video://progress", "生成完成，正在下载…".to_string());
                match provider::download_video(app, &base_url, &api_key, &task_id, limits).await {
                    Ok(path) => {
                        // 走统一封装：`gen://step` 是废弃通道，前端只订阅 step://event，
                        // 直接 emit 会让这条 done 记录既到不了界面也不落库（过程栏只剩 start）。
                        events::emit_step(
                            app,
                            "done",
                            "generate_video",
                            "manual",
                            json!({
                                "result": format!("视频已生成（本地路径: {}）", path),
                                "ms": started.elapsed().as_millis() as u64
                            }),
                        );
                        events::emit_media(app, "video", json!({ "kind": "url", "value": path }));
                        return Ok(path);
                    }
                    Err(e) => return Err(format!("下载视频失败：{}", e)),
                }
            }
            // note 是服务端的原始状态串，界面上刻意不展示（不准确且可能是请求参数）
            Ok(provider::PollOutcome::Pending(_note)) => {
                let secs = start.elapsed().as_secs();
                // 这里**不再**设硬闸：上面已经按用户配置的 timeout 截止（402-411），
                // 再叠一道写死的 600 秒会让"把超时调到 3600 秒"形同虚设，且设置页无从解释。
                // 生成中只显示已等待时间，不显示不准确的百分比与请求参数
                let _ = app.emit("video://progress", format!("生成中…{}s", secs));
            }
            Err(e) => return Err(e),
        }
    }
}

/// 视频生成。同步返回地址的服务直接出结果；
/// 异步服务（返回任务 ID）则后台轮询，通过 video://progress / video://result 推送。
#[tauri::command]
pub async fn generate_video(
    app: AppHandle,
    prompt: String,
    params: Option<String>,
    images: Option<Vec<String>>,
    // 首帧（data URL / 公网 URL）。与 last_frame 至少有一个非空 → 走 keyframe 模式
    first_frame: Option<String>,
    // 尾帧（data URL / 公网 URL）
    last_frame: Option<String>,
) -> Result<(), String> {
    // 命令层只负责把前端参数转成公共实现的调用；进度/结果事件由公共实现统一推送。
    do_generate_video(
        &app,
        &prompt,
        params.as_deref(),
        images.as_deref().unwrap_or(&[]),
        first_frame.as_deref(),
        last_frame.as_deref(),
        config::MediaMode::Video,
    )
    .await?;
    Ok(())
}


/// 生成一组文本的 embedding（OpenAI 兼容 /embeddings，方案 §12.5）。
///
/// 用 embedding 能力槽；本阶段无内部消费者（打通即结项知识库线 P0），
/// 供前端 / 后续知识库与记忆阶段 4 使用。
#[tauri::command]
pub async fn generate_embedding(
    app: AppHandle,
    state: State<'_, AppState>,
    input: Vec<String>,
) -> Result<Vec<Vec<f32>>, String> {
    let (model, provider_id) = {
        let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
        let slot = cfg
            .embedding
            .current()
            .cloned()
            .ok_or_else(|| "还没有配置 embedding 模型".to_string())?;
        (slot.model.clone(), slot.provider_id.clone())
    };
    let p = crate::find_provider(&state, &provider_id)?;
    ensure_plugin_ready(&app, &state, &provider_id, &model).await?;
    provider::generate_embedding(&p.base_url, &p.api_key, &model, &input).await
}

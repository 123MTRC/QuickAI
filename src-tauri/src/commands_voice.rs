//! 语音（TTS）命令：前端朗读按钮 / 自动朗读 / 模型朗读的播放取回与清理。
//!
//! 链路：前端（按钮/自动）→ `speak` → voice-tool 插件 tts_speak →
//! 音频拷贝到 `<数据目录>/voice/` → base64 返回前端播放。
//! 模型自主调用的 tts_speak 走工具路由，产物在插件 out/ 目录，
//! 前端凭步骤结果里的路径经 `voice_audio` 取回播放。

use base64::Engine;
use serde::Serialize;
use serde_json::json;
use tauri::{AppHandle, State};

use crate::{agent, plugin, AppState};

const VOICE_PLUGIN_ID: &str = "voice-tool";
const KEEP_AUDIO_FILES: usize = 50;

#[derive(Serialize)]
pub struct SpeakResult {
    pub path: String,
    pub engine: String,
    pub mime: String,
    pub audio_base64: String,
}

fn mime_of(path: &str) -> &'static str {
    let lower = path.to_lowercase();
    if lower.ends_with(".wav") {
        "audio/wav"
    } else {
        "audio/mpeg"
    }
}

/// 找到语音插件并调用其 tts_speak，返回 (音频绝对路径, 引擎名)。
async fn tts_via_plugin(
    app: &AppHandle,
    state: &State<'_, AppState>,
    text: &str,
    voice: Option<String>,
    rate: Option<String>,
) -> Result<(String, String), String> {
    let pid = {
        let host = state.plugins.lock().unwrap_or_else(|e| e.into_inner());
        let (_specs, route) = plugin::collect_tools(&host.plugins);
        route.get("tts_speak").cloned()
    };
    let Some(pid) = pid else {
        return Err(
            "语音插件（voice-tool）未安装或未启用：把插件文件夹放入 plugins/ 后重新扫描。"
                .to_string(),
        );
    };
    let mut args = json!({ "text": text });
    if let Some(v) = voice.filter(|s| !s.trim().is_empty()) {
        args["voice"] = json!(v);
    }
    if let Some(r) = rate.filter(|s| !s.trim().is_empty()) {
        args["rate"] = json!(r);
    }
    // 复用 run_tool：含 ensure_plugin_ready 懒启动、超时与重试
    let content = agent::run_tool(app, &pid, "tts_speak", &args.to_string()).await;
    // 插件返回 content = JSON 字符串 { "path": ..., "engine": ... }；
    // 兼容 content 即纯路径的形态
    let parsed: serde_json::Value = serde_json::from_str(&content).unwrap_or(serde_json::Value::Null);
    let path = parsed["path"]
        .as_str()
        .map(|s| s.to_string())
        .unwrap_or_else(|| content.trim().to_string());
    let engine = parsed["engine"]
        .as_str()
        .unwrap_or("unknown")
        .to_string();
    if path.is_empty() || !std::path::Path::new(&path).is_file() {
        return Err(content);
    }
    Ok((path, engine))
}

pub async fn speak_impl(
    app: &AppHandle,
    state: &State<'_, AppState>,
    text: &str,
    voice: Option<String>,
    rate: Option<String>,
) -> Result<SpeakResult, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("朗读失败：文本为空".to_string());
    }
    // 默认音色/语速来自插件自己的配置（plugin_cfg["voice-tool"].config，§19 修正：
    // 插件设置存插件配置，不进主配置）——调用方显式传参时覆盖
    let (cfg_voice, cfg_rate) = {
        let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
        let pc = cfg.plugin_cfg.get(VOICE_PLUGIN_ID);
        (
            pc.and_then(|p| p.config.get("voice").cloned())
                .filter(|s| !s.trim().is_empty()),
            pc.and_then(|p| p.config.get("rate").cloned())
                .filter(|s| !s.trim().is_empty()),
        )
    };
    let voice = voice.filter(|s| !s.trim().is_empty()).or(cfg_voice);
    let rate = rate.filter(|s| !s.trim().is_empty()).or(cfg_rate);
    let (src, engine) = tts_via_plugin(app, state, text, voice, rate).await?;

    // 拷贝到数据目录 voice/（统一落位与清理点）
    let voice_dir = {
        let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
        crate::db::data_dir(app, &cfg).join("voice")
    };
    std::fs::create_dir_all(&voice_dir).map_err(|e| format!("创建音频目录失败：{}", e))?;
    let ext = if src.to_lowercase().ends_with(".wav") { "wav" } else { "mp3" };
    let dest = voice_dir.join(format!("tts_{}.{}", crate::store::now_ms(), ext));
    std::fs::copy(&src, &dest).map_err(|e| format!("拷贝音频失败：{}", e))?;

    cleanup_voice_dir(&voice_dir);

    let bytes = std::fs::read(&dest).map_err(|e| format!("读取音频失败：{}", e))?;
    Ok(SpeakResult {
        path: dest.to_string_lossy().into_owned(),
        engine,
        mime: mime_of(&dest.to_string_lossy()).to_string(),
        audio_base64: base64::engine::general_purpose::STANDARD.encode(&bytes),
    })
}

fn cleanup_voice_dir(dir: &std::path::Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<(std::path::PathBuf, std::time::SystemTime)> = rd
        .flatten()
        .filter(|e| e.path().is_file())
        .map(|e| {
            let mt = e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
            (e.path(), mt)
        })
        .collect();
    files.sort_by(|a, b| b.1.cmp(&a.1));
    for (p, _) in files.iter().skip(KEEP_AUDIO_FILES) {
        let _ = std::fs::remove_file(p);
    }
}

/// 前端朗读按钮 / 自动朗读：合成并返回 base64 音频。
#[tauri::command]
pub async fn speak(
    app: AppHandle,
    state: State<'_, AppState>,
    text: String,
    voice: Option<String>,
    rate: Option<String>,
) -> Result<SpeakResult, String> {
    speak_impl(&app, &state, &text, voice, rate).await
}

/// 模型自主朗读（tts_speak 工具）的音频取回：路径必须落在语音插件 out/
/// 目录或数据目录 voice/ 下（防任意文件读取），返回 base64。
#[tauri::command]
pub async fn voice_audio(
    app: AppHandle,
    state: State<'_, AppState>,
    path: String,
) -> Result<SpeakResult, String> {
    // 白名单校验：插件 out/ 目录 或 数据目录 voice/
    let (plugin_out, voice_dir) = {
        let host = state.plugins.lock().unwrap_or_else(|e| e.into_inner());
        let out_dir = host
            .find_by_provider_id(VOICE_PLUGIN_ID)
            .map(|p| p.dir.join("out"))
            .ok_or_else(|| "语音插件未安装".to_string())?;
        let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
        (out_dir, crate::db::data_dir(&app, &cfg).join("voice"))
    };
    let p = std::path::PathBuf::from(&path);
    let allowed = {
        let norm = |pb: &std::path::Path| pb.to_string_lossy().replace('/', "\\").to_lowercase();
        let pt = norm(&p);
        let a = norm(&plugin_out);
        let b = norm(&voice_dir);
        pt.starts_with(&format!("{a}\\")) || pt.starts_with(&format!("{b}\\"))
    };
    if !allowed || !p.is_file() {
        return Err("路径不在允许的音频目录内".to_string());
    }
    let bytes = std::fs::read(&p).map_err(|e| format!("读取音频失败：{}", e))?;
    Ok(SpeakResult {
        path: path.clone(),
        engine: "plugin".to_string(),
        mime: mime_of(&path).to_string(),
        audio_base64: base64::engine::general_purpose::STANDARD.encode(&bytes),
    })
}

/// 手动清理：清空数据目录 voice/ 下的全部音频，返回删除数量。
#[tauri::command]
pub async fn voice_cleanup(state: State<'_, AppState>, app: AppHandle) -> Result<usize, String> {
    let dir = {
        let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
        crate::db::data_dir(&app, &cfg).join("voice")
    };
    let Ok(rd) = std::fs::read_dir(&dir) else { return Ok(0) };
    let mut n = 0usize;
    for e in rd.flatten() {
        if e.path().is_file() {
            if std::fs::remove_file(e.path()).is_ok() {
                n += 1;
            }
        }
    }
    Ok(n)
}

/// STT 语音转写（§八 STT）：前端录音（16k mono WAV base64）→ 临时文件 →
/// voice-tool 插件 stt_transcribe → 文本。
/// 插件内 faster-whisper 模型懒加载 + 首次下载可能超工具默认 30s 超时——
/// 这里直连插件 HTTP 并自持 300s 超时（不走 run_tool 的默认限）。
#[tauri::command]
pub async fn stt_transcribe(
    app: AppHandle,
    state: State<'_, AppState>,
    audio_base64: String,
) -> Result<String, String> {
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(audio_base64.as_bytes())
        .map_err(|e| format!("音频解码失败：{}", e))?;
    if bytes.len() < 1000 {
        return Err("录音太短或为空".to_string());
    }
    // 落临时 wav（数据目录 voice/ 下，跟随滚动清理）
    let (dir, wav_path) = {
        let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
        let dir = crate::db::data_dir(&app, &cfg).join("voice");
        (dir.clone(), dir.join(format!("stt_{}.wav", crate::store::now_ms())))
    };
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建音频目录失败：{}", e))?;
    std::fs::write(&wav_path, &bytes).map_err(|e| format!("写音频失败：{}", e))?;

    // 定位语音插件（按插件 id，不依赖模型工具路由——stt 是内部端点，模型不可见）
    let pid = plugin::provider_id_of(VOICE_PLUGIN_ID);
    let (base_url,) = {
        let host = state.plugins.lock().unwrap_or_else(|e| e.into_inner());
        let p = host
            .find_by_provider_id(&pid)
            .ok_or_else(|| "语音插件（voice-tool）未安装或未启用".to_string())?;
        (plugin::base_url_of(p.manifest.runtime.as_ref().map(|r| r.port).unwrap_or(0)),)
    };
    crate::ensure_plugin_ready(&app, &state, &pid, "").await?;

    let url = format!("{base_url}/tools/stt_transcribe");
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(300))
        .build()
        .map_err(|e| format!("HTTP 客户端构建失败：{}", e))?;
    let resp = client
        .post(&url)
        .json(&json!({ "arguments": { "audio_path": wav_path.to_string_lossy() } }))
        .send()
        .await
        .map_err(|e| format!("转写请求失败：{}", e))?;
    let v: serde_json::Value = resp.json().await.map_err(|e| format!("响应解析失败：{}", e))?;
    let content = v["content"].as_str().unwrap_or("");
    let parsed: serde_json::Value = serde_json::from_str(content)
        .map_err(|_| format!("转写返回异常：{}", content.chars().take(120).collect::<String>()))?;
    if let Some(err) = parsed["error"].as_str() {
        return Err(err.to_string());
    }
    let text = parsed["text"].as_str().unwrap_or("").trim().to_string();
    // 清理临时 wav（音频若保留供试听走 voice/ 的滚动清理；stt 临时件即刻删）
    let _ = std::fs::remove_file(&wav_path);
    Ok(text)
}

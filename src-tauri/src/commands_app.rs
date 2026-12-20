//! 配置、插件、内容库目录、备份、技能与提示词相关的命令。
//!
//! 从 `lib.rs` 拆出（计划见 `docs/巨石文件拆分计划.md`）。判据是变化原因：
//! 这些命令都跟着"用户怎么配置这个程序"变，与对话流程、媒体生成是几件不同的事。
//!
//! 本轮只做搬运：位置变了，逻辑一行未改。

use serde::Serialize;


use tauri::{AppHandle, Manager, State};

use crate::config::{AppConfig, WorkspaceMeta};
use crate::{
    config, db, ensure_plugin_ready, events, library, plugin, presets, store, windowing, AppState,
};

#[tauri::command]
pub fn get_config(state: State<'_, AppState>) -> AppConfig {
    let mut cfg = state.config.lock().unwrap_or_else(|e| e.into_inner()).clone();
    // 插件 provider 只在运行时注入，由插件目录是否存在决定，不写进配置文件
    let host = state.plugins.lock().unwrap_or_else(|e| e.into_inner());
    cfg.providers.extend(plugin::providers_of(&host.plugins));
    cfg
}

/// 列出插件及其运行/就绪状态。
/// 命令要做成 async：同步命令跑在主线程，任何耗时都会冻住界面。
#[tauri::command]
pub async fn plugin_status(
    state: State<'_, AppState>,
) -> Result<Vec<plugin::PluginStatus>, String> {
    Ok(state.plugins.lock().unwrap_or_else(|e| e.into_inner()).status())
}

/// 保存插件配置的返回：最新状态 + 整理好的面板值。
/// 面板值由前端提交进 draft 后统一落盘（与 API 服务 / 图床同一套），后端不再自己写配置。
#[derive(Serialize)]
pub struct SavePluginResult {
    status: Vec<plugin::PluginStatus>,
    /// 面板值（APP 的用户配置形态）；model 走能力槽，不在这里
    cfg: config::PluginCfg,
}

/// 保存插件配置：把面板值应用到插件运行态（运行中且启动参数变了会重启）。
/// 插件目录只提供默认值、全程只读，插件依旧可独立拆换。
/// 能力联动（把模型挂到对应能力槽）由前端按插件 config_ui 的 capability 声明通用处理，
/// 后端不写任何插件专属分支、不认识任何具体模型/投影字段。
#[tauri::command]
pub async fn save_plugin_config(
    app: AppHandle,
    state: State<'_, AppState>,
    provider_id: String,
    patch: plugin::PluginConfigPatch,
) -> Result<SavePluginResult, String> {
    // 面板值整理成插件配置（§19.3）：存储真源是**插件目录的 config.json**
    // （跟插件走，§19 方向修正）——不再经前端 draft / 主配置 config.json
    let pcfg = plugin_cfg_from_patch(&patch);
    {
        let mut host = state.plugins.lock().unwrap_or_else(|e| e.into_inner());
        host.save_manifest(&provider_id, patch)?;
        // 写 per-plugin 配置文件（插件目录里除本体与 plugin.json 声明外唯一会写的文件）
        let dir = host
            .find_by_provider_id(&provider_id)
            .map(|p| p.dir.clone())
            .ok_or_else(|| format!("找不到插件 {}", provider_id))?;
        plugin::save_plugin_cfg_file(&dir, &pcfg)?;
    }
    // 更新前端镜像（config.plugin_cfg 契约不变）——不再落 config.json
    state
        .config
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .plugin_cfg
        .insert(provider_id.clone(), pcfg.clone());

    let st = {
        let host = state.plugins.lock().unwrap_or_else(|e| e.into_inner());
        host.status()
    };
    // 保存（可能触发重启）后把最新状态推给前端：复用上面算好的 st，不再重算 status()
    events::emit_plugin_status_with(&app, st.clone());
    Ok(SavePluginResult { status: st, cfg: pcfg })
}

/// 设置内容库的存放目录（`conversations.db` + `skills/` + `prompts/`）。
/// `None` = 回到默认的应用数据目录。
/// 会把现有数据一并搬过去（目标已存在同名文件则不覆盖），搬完立刻切换，无需重启。
/// 无需重启。config.json 始终留在应用数据目录，不受影响。
#[tauri::command]
pub fn set_data_dir(
    app: AppHandle,
    state: State<AppState>,
    dir: Option<String>,
) -> Result<String, String> {
    let want = dir
        .as_deref()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());
    let target: std::path::PathBuf = match &want {
        Some(p) => {
            let d = std::path::PathBuf::from(p);
            if !d.is_dir() {
                return Err(format!("目录不存在：{}", p));
            }
            d
        }
        None => app
            .path()
            .app_data_dir()
            .map_err(|e| format!("取默认数据目录失败：{}", e))?,
    };

    let cur_path = {
        let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
        db::db_path(&app, &cfg)
    };
    let next_path = target.join("conversations.db");
    if cur_path != next_path {
        // 对话库 + 技能库 + 提示词库 + 记忆库一起搬过去
        let from_data = cur_path.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        library::move_libs(&from_data, &target)?;
        db::move_db_files(&cur_path, &next_path)?;
        // 记忆库（memory.db）与对话库同目录同待遇（阶段 3，§12.1）
        let mem_cur = from_data.join("memory.db");
        if mem_cur.exists() {
            db::move_db_files(&mem_cur, &target.join("memory.db"))?;
        }
        // 知识库（knowledge.db）同待遇（§18.2）
        let kb_cur = from_data.join("knowledge.db");
        if kb_cur.exists() {
            db::move_db_files(&kb_cur, &target.join("knowledge.db"))?;
        }
    }

    let mut cfg = state.config.lock().unwrap_or_else(|e| e.into_inner()).clone();
    cfg.data_dir = want;
    config::save(&app, &cfg, "set_data_dir").map_err(|e| e.to_string())?;
    *state.config.lock().unwrap_or_else(|e| e.into_inner()) = cfg.clone();
    db::reopen(&app, &cfg)?;
    // 记忆库跟随重开（新目录没有旧库时就地新建空库）
    if let Err(e) = db::mem_reopen(&app, &cfg) {
        config::log_line(&app, &format!("db: 搬移后重开记忆库失败：{}", e));
    }
    // 知识库同理（§18.2）
    if let Err(e) = crate::kb::kb_reopen(&app, &cfg) {
        config::log_line(&app, &format!("kb: 搬移后重开知识库失败：{}", e));
    }
    Ok(next_path.to_string_lossy().to_string())
}

/// 是否处于**便携模式**（数据根目录由环境变量 `QUICKAI_HOME` 指定）。
///
/// 便携模式下设置页的「更改数据目录」无效（环境变量优先级最高），
/// 前端据此隐藏那两个按钮并给出说明，避免用户面对一个点了没反应的控件。
#[tauri::command]
pub fn portable_mode() -> bool {
    config::home_override().is_some()
}

/// 导出全部对话为 Markdown（一个对话一个文件）。
///
/// 兑现 `clear_conversation` 注释里「记录本身保留（**便于导出知识库**）」：
/// 清空上下文不丢记录，随时能整体导出成可读文本，交给别的工具或当资料归档。
#[tauri::command]
pub fn export_conversations(
    app: AppHandle,
    state: State<AppState>,
    dir: String,
) -> Result<usize, String> {
    let dir = dir.trim();
    if dir.is_empty() {
        return Err("导出目录为空".to_string());
    }
    let root = std::path::PathBuf::from(dir);
    std::fs::create_dir_all(&root).map_err(|e| format!("创建导出目录失败：{}", e))?;

    let list = state.conversations.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let mut n = 0usize;
    for (i, c) in list.iter().enumerate() {
        let base = library::slug(if c.title.trim().is_empty() {
            "未命名对话"
        } else {
            c.title.trim()
        });
        // 带序号：导出后按时间/顺序一眼能排出先后
        let name = if base.is_empty() {
            format!("{:03}-对话", i + 1)
        } else {
            format!("{:03}-{}", i + 1, base)
        };
        let p = root.join(format!("{}.md", name));
        std::fs::write(&p, store::to_markdown(c))
            .map_err(|e| format!("写入 {} 失败：{}", p.display(), e))?;
        n += 1;
    }
    config::log_line(&app, &format!("导出对话 {} 条到 {:?}", n, root));
    Ok(n)
}

/// 递归拷贝目录，返回拷贝的文件数。
///
/// 没有引入 `fs_extra` 之类的依赖：备份只需要"原样复制一棵小目录树"，
/// 十几行足够，不必为一个功能多背一个 crate。
fn copy_dir_all(src: &std::path::Path, dst: &std::path::Path) -> Result<usize, String> {
    std::fs::create_dir_all(dst).map_err(|e| format!("创建 {} 失败：{}", dst.display(), e))?;
    let mut n = 0usize;
    for e in std::fs::read_dir(src).map_err(|e| format!("读取 {} 失败：{}", src.display(), e))? {
        let e = e.map_err(|e| format!("遍历 {} 失败：{}", src.display(), e))?;
        let from = e.path();
        let to = dst.join(e.file_name());
        if from.is_dir() {
            n += copy_dir_all(&from, &to)?;
        } else {
            std::fs::copy(&from, &to)
                .map_err(|e| format!("拷贝 {} 失败：{}", from.display(), e))?;
            n += 1;
        }
    }
    Ok(n)
}

/// 一键备份：把「设置 + 对话库 + 技能 + 提示词」原样拷一份到指定目录。
///
/// **与「导出对话（Markdown）」是两件事，两者并存**：
/// - 导出 = 给人看的一次性档案（媒体只留占位、格式已转、且不可导回），适合当知识库交给别的工具；
/// - 备份 = **可恢复的副本**（原样拷 db，放回数据目录应用即照常读写）。
///
/// 关键一步是**拷贝前先 `db::checkpoint()`**：未落盘的提交还留在 `-wal` 里，
/// 只拷主库会漏掉最后一段对话；checkpoint 把 WAL 写回主库并截断之后，
/// 单个 `conversations.db` 就是完整的，不必再拷 `-wal` / `-shm`。
/// （这也是它比外部脚本可靠的地方：脚本做不到 checkpoint，只能连三个文件一起拷，
/// 或者要求用户先退出应用。）
///
/// 恢复**故意不做成自动命令**：它是覆盖式的破坏性操作，一年也用不上一两次，
/// 让人手动把文件拷回数据目录更安全。备份里会写一份 `备份说明.txt` 说明怎么恢复。
#[tauri::command]
pub fn create_backup(
    app: AppHandle,
    state: State<AppState>,
    dir: String,
) -> Result<String, String> {
    let root = std::path::PathBuf::from(dir.trim());
    if dir.trim().is_empty() {
        return Err("备份目录为空".to_string());
    }
    let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner()).clone();

    // 1) 先把 WAL 落回主库 —— 之后单文件即完整
    db::checkpoint();

    let data_dir = db::data_dir(&app, &cfg);
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let dest = root.join(format!("quickai-backup-{}", stamp));
    std::fs::create_dir_all(&dest).map_err(|e| format!("创建备份目录失败：{}", e))?;

    let mut items: Vec<String> = Vec::new();

    // 2) 对话库（唯一、不可重建）
    let db_file = db::db_path(&app, &cfg);
    if db_file.exists() {
        std::fs::copy(&db_file, dest.join("conversations.db"))
            .map_err(|e| format!("拷贝对话库失败：{}", e))?;
        items.push("conversations.db —— 全部对话".to_string());
    }
    // 3) 设置（含 API Key：备份里是明文，别随手分享）
    let cfg_file = config::config_path(&app).map_err(|e| format!("定位配置失败：{}", e))?;
    if cfg_file.exists() {
        std::fs::copy(&cfg_file, dest.join("config.json"))
            .map_err(|e| format!("拷贝配置失败：{}", e))?;
        items.push("config.json —— 服务 / API Key / 能力槽 / 窗口几何".to_string());
    }
    // 4) 技能与提示词（没用过就没有这两个目录，跳过不报错）
    for (name, label) in [("skills", "技能"), ("prompts", "提示词")] {
        let src = data_dir.join(name);
        if src.is_dir() {
            let n = copy_dir_all(&src, &dest.join(name))?;
            items.push(format!("{}/ —— {label} {n} 个文件", name));
        }
    }
    // 5) 图床预设（只拷外置那份；内置的编在 exe 里，不需要备份）
    let preset_file = presets::external_path(&app, &cfg);
    if preset_file.is_file() {
        std::fs::copy(&preset_file, dest.join(presets::EXTERNAL_FILE))
            .map_err(|e| format!("拷贝图床预设失败：{}", e))?;
        items.push(format!("{} —— 图床预设", presets::EXTERNAL_FILE));
    }

    // 6) 写一份说明：将来恢复时不靠记忆（目录在哪、覆盖风险、插件不在备份里）
    let note = format!(
        "QuickAI 备份 {stamp}\n\
         \n\
         包含：\n{}\n\
         \n\
         --- 怎么恢复 ---\n\
         1. 退出 QuickAI（托盘图标右键退出；不要用任务管理器强杀）\n\
         2. conversations.db 放回数据目录：{}\n\
         3. 要连设置一起恢复：config.json 放回 {}\n\
         4. skills/ 与 prompts/ 放回数据目录（有的话）\n\
         5. 重新启动\n\
         \n\
         注意：恢复是覆盖式的，会顶掉当前数据 —— 动手前先给现有数据目录留一份副本。\n\
         \n\
         --- 不在备份里的东西 ---\n\
         plugins/ 目录（插件运行时，含 embeddable Python / SearXNG，约 181 MB）：\n\
         体积大且可从官方重新获取，故不进日常备份；请确保它的获取来源另有记录。\n",
        items
            .iter()
            .map(|s| format!("  - {s}"))
            .collect::<Vec<_>>()
            .join("\n"),
        data_dir.display(),
        cfg_file.display(),
    );
    let _ = std::fs::write(dest.join("备份说明.txt"), note);

    config::log_line(
        &app,
        &format!("备份完成 → {:?}（{} 项）", dest, items.len()),
    );
    Ok(dest.to_string_lossy().to_string())
}

/// 技能库：按条目分文件存（`<data_dir>/skills/<id>/SKILL.md` + `refs/`），不进数据库。
#[tauri::command]
pub fn list_skills(app: AppHandle, state: State<AppState>) -> Result<Vec<config::Skill>, String> {
    let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner()).clone();
    library::load_skills(&app, &cfg)
}

#[tauri::command]
pub fn save_skills(
    app: AppHandle,
    state: State<AppState>,
    list: Vec<config::Skill>,
) -> Result<(), String> {
    let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner()).clone();
    library::save_skills(&app, &cfg, &list)
}

/// 图床预设清单（内置 + 外置合并）。
/// 返回空数组表示"没有预设"，前端据此回到手填 7 项的老路径 —— 所以这命令不会失败。
#[tauri::command]
pub fn list_image_host_presets(
    app: AppHandle,
    state: State<AppState>,
) -> presets::PresetsResult {
    let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner()).clone();
    presets::load(&app, &cfg)
}

/// 系统提示词模板库：同样按条目分文件存（`<data_dir>/prompts/<id>.md`）。
#[tauri::command]
pub fn list_prompts(
    app: AppHandle,
    state: State<AppState>,
) -> Result<Vec<config::PromptTemplate>, String> {
    let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner()).clone();
    library::load_prompts(&app, &cfg)
}

#[tauri::command]
pub fn save_prompts(
    app: AppHandle,
    state: State<AppState>,
    list: Vec<config::PromptTemplate>,
) -> Result<(), String> {
    let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner()).clone();
    library::save_prompts(&app, &cfg, &list)
}

/// 一次性迁移：旧版本把技能库 / 提示词库存在 `config.json` 里，现在落成独立文件。
/// 只读不写 config.json —— 那两个字段已从 AppConfig 移除，下次保存配置时自然消失。
pub(crate) fn migrate_libs_from_config(app: &AppHandle) {
    #[derive(serde::Deserialize, Default)]
    struct LegacyLibs {
        #[serde(default)]
        skills: Vec<config::Skill>,
        #[serde(default)]
        system_prompts: Vec<config::PromptTemplate>,
    }
    // 取不到配置目录就放弃迁移：这条路径只在旧版本升级时走一次，
    // 拿错目录比不迁移更糟（会把技能写进莫名其妙的地方）。
    let Ok(cfg_path) = config::config_path(app) else {
        return;
    };
    let raw = std::fs::read_to_string(&cfg_path).unwrap_or_default();
    let Ok(legacy) = serde_json::from_str::<LegacyLibs>(&raw) else {
        return;
    };
    if legacy.skills.is_empty() && legacy.system_prompts.is_empty() {
        return;
    }
    let cfg = {
        // 迁移发生在 manage(AppState) 之前，state 还拿不到，直接读配置文件取 data_dir
        let raw2 = std::fs::read_to_string(&cfg_path).unwrap_or_default();
        serde_json::from_str::<config::AppConfig>(&raw2).unwrap_or_default()
    };
    let _ = library::save_skills(app, &cfg, &legacy.skills);
    let _ = library::save_prompts(app, &cfg, &legacy.system_prompts);
    config::log_line(
        app,
        &format!(
            "迁移 config.json → 独立文件：技能 {} 条 / 提示词 {} 条",
            legacy.skills.len(),
            legacy.system_prompts.len()
        ),
    );
}

/// 把插件设置面板提交的值整理成 APP 侧要保存的配置。
/// model 不在这里：它是能力槽里的值，已经存在 AppConfig 的 chat / vision 等 slots 中。
fn plugin_cfg_from_patch(patch: &plugin::PluginConfigPatch) -> config::PluginCfg {
    let f = &patch.fields;
    let mut m = std::collections::HashMap::new();
    for (k, v) in f.iter() {
        // command/port/args/autostart/enabled 有独立字段承载；model 走能力槽，都不进这里
        if matches!(
            k.as_str(),
            "command" | "port" | "args" | "autostart" | "enabled" | "model"
        ) {
            continue
        }
        let s = match v {
            serde_json::Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        m.insert(k.clone(), s);
    }
    config::PluginCfg {
        command: f.get("command").and_then(|v| v.as_str()).map(|s| s.to_string()),
        port: f.get("port").and_then(|v| v.as_u64()).map(|n| n as u16),
        args: f.get("args").and_then(|v| v.as_array()).map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                .collect()
        }),
        config: m,
        autostart: f.get("autostart").and_then(|v| v.as_bool()),
        enabled: f.get("enabled").and_then(|v| v.as_bool()),
    }
}

/// 停止某个插件的进程。async：kill + 等待 + 可能的 netstat 反查都要时间，
/// 放主线程会把界面冻住。
#[tauri::command]
pub async fn stop_plugin(
    app: AppHandle,
    state: State<'_, AppState>,
    provider_id: String,
) -> Result<(), String> {
    let did = {
        let mut host = state.plugins.lock().unwrap_or_else(|e| e.into_inner());
        host.stop(&provider_id)
    };
    if did {
        events::emit_plugin_status(&app, &state.plugins);
        Ok(())
    } else {
        Err("这个插件当前没有在运行".to_string())
    }
}

/// 重启某个插件（改了参数/端口后用）
#[tauri::command]
pub async fn restart_plugin(
    app: AppHandle,
    state: State<'_, AppState>,
    provider_id: String,
) -> Result<(), String> {
    {
        let mut host = state.plugins.lock().unwrap_or_else(|e| e.into_inner());
        host.stop(&provider_id);
    }
    // 停完先推一次状态，再拉起（拉起成功会再推 ready）
    events::emit_plugin_status(&app, &state.plugins);
    start_plugin(app, state, provider_id, None).await
}

/// 重新扫描插件目录：新增或删掉插件不用重启 app（磁盘扫描，用 async）
#[tauri::command]
pub async fn rescan_plugins(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<plugin::PluginStatus>, String> {
    // 插件配置从各插件目录加载（§19.3）：存储真源是 per-plugin config.json，
    // rescan 后重读并应用，同时刷新前端镜像
    let cfgs = {
        let host = state.plugins.lock().unwrap_or_else(|e| e.into_inner());
        let mut map = std::collections::HashMap::new();
        for p in host.plugins.iter() {
            map.insert(p.manifest.id.clone(), plugin::load_plugin_cfg(&p.dir));
        }
        map
    };
    let st = {
        let mut host = state.plugins.lock().unwrap_or_else(|e| e.into_inner());
        host.rescan();
        host.apply_cfg(&cfgs);
        host.status()
    };
    state
        .config
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .plugin_cfg = cfgs;
    // 扫描后把最新状态推给前端（设置页靠这个事件实时刷新，不必等它的返回值）
    events::emit_plugin_status(&app, &state.plugins);
    Ok(st)
}

/// 用系统默认程序打开日志文件：这是真正独立的窗口，可与主窗口并排查看。
/// （应用内的次级 WebView 窗口在本机始终白屏，故不走那条路。）
#[tauri::command]
pub async fn open_log_window(
    state: State<'_, AppState>,
    provider_id: Option<String>,
) -> Result<(), String> {
    let path = {
        let host = state.plugins.lock().unwrap_or_else(|e| e.into_inner());
        match provider_id {
            Some(pid) => {
                let p = host
                    .find_by_provider_id(&pid)
                    .ok_or_else(|| "找不到对应插件".to_string())?;
                p.dir.join("sidecar.log")
            }
            None => {
                let p = host.plugins.first().ok_or_else(|| "没有插件".to_string())?;
                p.dir.join("sidecar.log")
            }
        }
    };
    if !path.exists() {
        return Err("日志文件还不存在，先启动一次插件。".to_string())
    }

    open_with_default_app(&path)
}

/// 打开日志文件。.log 通常没有默认关联程序，用 cmd start 会没反应，
/// 所以直接用记事本打开（Windows 一定存在，也不会闪控制台窗口）。
fn open_with_default_app(path: &std::path::Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        if std::process::Command::new("notepad.exe")
            .arg(path)
            .spawn()
            .is_ok()
        {
            return Ok(())
        }
        // 兜底：交给系统决定
        std::process::Command::new("cmd")
            .args(["/c", "start", "", path.to_string_lossy().as_ref()])
            .spawn()
            .map_err(|e| format!("打开失败：{}", e))?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Err("当前平台不支持外部打开".to_string())
    }
}

/// 用系统默认程序打开日志文件（排查时的兜底手段）
#[tauri::command]
pub async fn open_log_externally(
    state: State<'_, AppState>,
    provider_id: String,
) -> Result<(), String> {
    let path = {
        let host = state.plugins.lock().unwrap_or_else(|e| e.into_inner());
        let p = host
            .find_by_provider_id(&provider_id)
            .ok_or_else(|| "找不到对应插件".to_string())?;
        p.dir.join("sidecar.log")
    };
    if !path.exists() {
        return Err("日志文件还不存在，先启动一次插件。".to_string())
    }

    open_with_default_app(&path)
}

/// 手动启动某个插件（设置页用）；不给 model 时自动从能力槽里找
#[tauri::command]
pub async fn start_plugin(
    app: AppHandle,
    state: State<'_, AppState>,
    provider_id: String,
    model: Option<String>,
) -> Result<(), String> {
    // 工具型插件（例如联网搜索）不需要模型；只有真正需要模型的插件才强制在能力里配模型。
    let needs_model = {
        let host = state.plugins.lock().unwrap_or_else(|e| e.into_inner());
        host.requires_model(&provider_id)
    };

    let model = if needs_model {
        match model {
            Some(m) if !m.trim().is_empty() => m,
            _ => {
                let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
                cfg.model_for(&provider_id)
            }
        }
    } else {
        model.unwrap_or_default()
    };

    if needs_model && model.trim().is_empty() {
        return Err(
            "这个插件还没在任何能力里配置模型，先到「能力分配」里给它选一个模型。".to_string(),
        )
    }

    ensure_plugin_ready(&app, &state, &provider_id, &model).await
}

/// 列出某个插件提供的可选模型（plugins/<id>/models/*.gguf）
#[tauri::command]
pub fn list_plugin_models(state: State<'_, AppState>, provider_id: String) -> Vec<String> {
    let host = state.plugins.lock().unwrap_or_else(|e| e.into_inner());
    match host.find_by_provider_id(&provider_id) {
        Some(p) => plugin::models_of(p),
        None => vec![],
    }
}

#[tauri::command]
pub async fn save_config(
    app: AppHandle,
    state: State<'_, AppState>,
    mut cfg: AppConfig,
) -> Result<(), String> {
    let new_hotkey = cfg.hotkey.clone();
    // 插件 provider 是运行时注入的派生数据（见 get_config），不落盘：
    // 它该由插件目录是否存在决定；写进 config.json 会留下删不掉、也与实际插件对不上的陈旧条目
    cfg.providers.retain(|p| !p.id.starts_with("plugin:"));
    // 注：plugin_cfg 现在是前端 draft 的一部分，与其它配置一样由前端提交、这里照单保存，
    // 不再需要后端兜底覆盖（与 API 服务 / 图床同一套逻辑）。
    // 工作空间是唯一的例外：它归 Tab 管、存在独立的 workspaces.json 里，不归设置管。
    // 这里**剥离**掉这两个字段再落盘（而不是拿权威值回填）：无论前端 draft 多陈旧，
    // 都不可能把工作空间写进 config.json，更不可能冲掉它 —— 设置保存到此为止。
    // 剥离只作用于落盘内容；内存态随后用独立文件的权威值补回，
    // 保证「注入前检查是否被激活」这一步始终读得到正确的激活项。
    let (ws_snapshot, active_snapshot) = config::load_workspaces(&app);
    // 落盘：config::save 内部已统一剥离工作空间字段（覆盖 persist_geom 等所有写盘路径）
    config::save(&app, &cfg, "save_config(前端)").map_err(|e| e.to_string())?;
    let auto_hide = cfg.auto_hide_on_blur;
    *state.config.lock().unwrap_or_else(|e| e.into_inner()) = cfg;
    {
        let mut g = state.config.lock().unwrap_or_else(|e| e.into_inner());
        g.workspaces = ws_snapshot;
        g.active_workspace = active_snapshot;
    }

    let changed = new_hotkey != *state.hotkey.lock().unwrap_or_else(|e| e.into_inner());
    if changed {
        windowing::register_hotkey(&app, &new_hotkey)?;
    }
    *state.auto_hide.lock().unwrap_or_else(|e| e.into_inner()) = auto_hide;
    Ok(())
}

/// 工作空间 Tab **独占**的保存入口：只写独立的 workspaces.json，不碰 config.json。
///
/// 刻意不与设置共用写盘通道 —— 工作空间的「存在」与「激活」归 Tab 管，
/// 设置保存（见上方 save_config）无权改动它。这里也不触发任何注入过程：
/// 注入只是在对话前被动读取这份数据，并检查当前是否已有被激活的工作空间。
#[tauri::command]
pub async fn save_workspaces(
    app: AppHandle,
    state: State<'_, AppState>,
    workspaces: Vec<WorkspaceMeta>,
    active_workspace: Option<String>,
) -> Result<(), String> {
    config::save_workspaces(&app, &workspaces, active_workspace.clone())
        .map_err(|e| e.to_string())?;
    // 同步内存态：agent 注入前的检查、glob / 搜索的根目录，都只认 state.config 里的这份。
    let mut g = state.config.lock().unwrap_or_else(|e| e.into_inner());
    g.workspaces = workspaces;
    g.active_workspace = active_workspace;
    Ok(())
}

#[tauri::command]
pub async fn set_hotkey(
    app: AppHandle,
    state: State<'_, AppState>,
    hotkey: String,
) -> Result<String, String> {
    windowing::register_hotkey(&app, &hotkey)?;
    let _ = state;
    Ok(hotkey)
}


// ---------------------------------------------------------------- 常驻记忆审查（阶段 3.5，§12.6）

/// 全部长期记忆（设置页「常驻记忆」块审查用），更新时间倒序。
#[tauri::command]
pub fn list_all_memories() -> Result<Vec<crate::db::MemoryRow>, String> {
    crate::db::memory_all()
}

/// 删除一条长期记忆（设置页单条删除）。
#[tauri::command]
pub fn delete_memory(id: i64) -> Result<Option<String>, String> {
    crate::db::memory_delete(id)
}

// ---------------------------------------------------------------- 工作空间文件管理器（只读 v1）
// 左侧「工作空间」Tab 管理区下方的文件树 + 预览。两个命令全部只读：
// 写操作与 agent 的 write_file/edit_file 职责重叠且有误删风险（设计 §2，D2）。
// 路径边界统一走 file_io::resolve_within——绝对路径拒外、`..` 拒越界、
// canonicalize 挡符号链接逃逸（§16.10 那套已测逻辑，这里不重写）。

/// 单目录条目上限（设计 §2）：node_modules 这类巨型目录不拖垮 IPC，
/// 超出部分计数返回，前端渲染「还有 N 项未显示」占位行。
const WS_LIST_CAP: usize = 500;
/// 文本预览读取上限：超出截断并标注，前端提示用系统程序看全文。
const WS_READ_CAP: u64 = 256 * 1024;

#[derive(Debug, Clone, serde::Serialize)]
pub struct WsDirEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    /// 修改时间（Unix 毫秒；取不到为 0）
    pub modified_ms: u64,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct WsDirList {
    pub entries: Vec<WsDirEntry>,
    /// 超出上限被隐藏的条目数（0 = 全量）
    pub hidden: u64,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct WsFileContent {
    /// 文本内容（is_text=false 时为空串；超出上限截断）
    pub content: String,
    pub size: u64,
    pub truncated: bool,
    pub is_text: bool,
}

/// 目录条目排序（纯函数，可测）：目录在前、文件在后，各按名称大小写不敏感升序。
fn ws_sort_entries(entries: &mut [WsDirEntry]) {
    entries.sort_by(|a, b| match (b.is_dir, a.is_dir) {
        // b 在前 a 在后：目录优先
        (true, false) => std::cmp::Ordering::Greater,
        (false, true) => std::cmp::Ordering::Less,
        _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
    });
}

/// 二进制嗅探（纯函数，可测）：头部出现 NUL 字节即视为二进制。
/// 依据：文本文件（任何常见编码）几乎不会含 NUL；可执行文件/图片/压缩包必含。
fn ws_sniff_is_text(bytes: &[u8]) -> bool {
    !bytes.contains(&0)
}

/// 条目上限（纯函数，可测）：超上限截断，返回（保留条目, 被隐藏数）。
fn ws_cap_entries(entries: Vec<WsDirEntry>, max: usize) -> (Vec<WsDirEntry>, u64) {
    if entries.len() <= max {
        return (entries, 0);
    }
    let hidden = entries.len() - max;
    (entries.into_iter().take(max).collect(), hidden as u64)
}

/// 当前工作空间根（两个命令共用的前置）。
fn ws_root(state: &State<'_, AppState>) -> Result<std::path::PathBuf, String> {
    let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
    let root = crate::config::active_workspace_path(&cfg).ok_or_else(|| {
        "未设置工作空间：先在「工作空间」页新建并激活一个，再浏览文件。".to_string()
    })?;
    Ok(std::path::PathBuf::from(root))
}

/// 列出工作空间内某目录（rel 相对根，"" = 根）。只读一层，前端懒加载逐层展开。
#[tauri::command]
pub fn fs_list_workspace_dir(
    state: State<'_, AppState>,
    rel: String,
) -> Result<WsDirList, String> {
    let root = ws_root(&state)?;
    // metadata 跟随符号链接：目录树里 symlink 目录按目录呈现；
    // 真正点进去时 resolve_within 的 canonicalize 会挡住指向外部的逃逸
    let dir = crate::file_io::resolve_within(&root, &rel)?;
    let rd = std::fs::read_dir(&dir).map_err(|e| format!("读取目录失败：{}", e))?;
    let mut entries: Vec<WsDirEntry> = Vec::new();
    for e in rd.flatten() {
        // 单条 metadata 失败（竞态删除/权限）跳过，不拖垮整个目录列表
        let Ok(md) = e.path().metadata() else { continue };
        let modified_ms = md
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        entries.push(WsDirEntry {
            name: e.file_name().to_string_lossy().into_owned(),
            is_dir: md.is_dir(),
            size: md.len(),
            modified_ms,
        });
    }
    ws_sort_entries(&mut entries);
    let (list, hidden) = ws_cap_entries(entries, WS_LIST_CAP);
    Ok(WsDirList { entries: list, hidden })
}

/// 读取工作空间内某文本文件（rel 相对根）。文本 ≤ 256KB，超出截断；
/// 二进制（头部含 NUL）不硬读，is_text=false 交给前端展示元信息。
#[tauri::command]
pub fn fs_read_workspace_file(
    state: State<'_, AppState>,
    rel: String,
) -> Result<WsFileContent, String> {
    let root = ws_root(&state)?;
    let file = crate::file_io::resolve_within(&root, &rel)?;
    let md = std::fs::metadata(&file).map_err(|e| format!("读取文件失败：{}", e))?;
    if md.is_dir() {
        return Err("这是一个目录，请在文件树里展开它。".to_string());
    }
    let size = md.len();
    use std::io::Read as _;
    let mut buf = Vec::new();
    std::fs::File::open(&file)
        .map_err(|e| format!("打开文件失败：{}", e))?
        .take(WS_READ_CAP)
        .read_to_end(&mut buf)
        .map_err(|e| format!("读取失败：{}", e))?;
    let is_text = ws_sniff_is_text(&buf);
    let content = if is_text {
        String::from_utf8_lossy(&buf).into_owned()
    } else {
        String::new()
    };
    Ok(WsFileContent {
        content,
        size,
        truncated: size > WS_READ_CAP,
        is_text,
    })
}

#[cfg(test)]
mod file_manager_tests {
    use super::*;

    /// 排序：目录在前、文件在后，同组内名称大小写不敏感升序（D4：隐藏项不跳过）
    #[test]
    fn entries_sort_dirs_first_case_insensitive() {
        let mut es = vec![
            WsDirEntry { name: "zeta.txt".into(), is_dir: false, size: 0, modified_ms: 0 },
            WsDirEntry { name: ".gitignore".into(), is_dir: false, size: 0, modified_ms: 0 },
            WsDirEntry { name: "Beta".into(), is_dir: true, size: 0, modified_ms: 0 },
            WsDirEntry { name: "apple.md".into(), is_dir: false, size: 0, modified_ms: 0 },
            WsDirEntry { name: "alpha".into(), is_dir: true, size: 0, modified_ms: 0 },
        ];
        ws_sort_entries(&mut es);
        let names: Vec<&str> = es.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["alpha", "Beta", ".gitignore", "apple.md", "zeta.txt"]);
    }

    /// 二进制嗅探：纯文本通过；含 NUL 判二进制；空文件按文本处理
    #[test]
    fn sniff_binary_by_nul() {
        assert!(ws_sniff_is_text(b"hello world"));
        assert!(ws_sniff_is_text(b""));
        assert!(!ws_sniff_is_text(b"PNG\x00rest"));
        assert!(!ws_sniff_is_text(&[0x89, b'P', b'N', b'G', 0, 0]));
    }

    /// 上限：未超原样返回；超出截断并给出被隐藏数
    #[test]
    fn cap_entries_over_limit() {
        let mk = |n: usize| -> Vec<WsDirEntry> {
            (0..n)
                .map(|i| WsDirEntry { name: format!("f{i}"), is_dir: false, size: 0, modified_ms: 0 })
                .collect()
        };
        let (kept, hidden) = ws_cap_entries(mk(10), 500);
        assert_eq!((kept.len(), hidden), (10, 0));
        let (kept, hidden) = ws_cap_entries(mk(600), 500);
        assert_eq!((kept.len(), hidden), (500, 100));
        assert_eq!(kept[499].name, "f499");
    }
}

// ---------------------------------------------------------------- 输入框附件落盘（输入框文件支持优化）
// 拖入输入框的「其它文件」（pdf/zip/exe/音视频…）此前是假支持：chip 显示了、发送时静默丢弃。
// 现在发送时落盘到工作空间 files/，路径回喂模型（read_file 按需读），与「生成物落 files/」
// 的既有语义呼应（设计 §2.3，D1）。

/// 附件落盘大小上限（解码后字节）：base64 走 IPC 内存 ×1.33，再大卡界面。
const WS_ATTACH_MAX: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone, serde::Serialize)]
pub struct WsSaved {
    /// 磁盘绝对路径（未激活工作空间时回退 data_dir/files/，只有这个可用）
    pub abs_path: String,
    /// 相对工作空间根的路径（files/xxx）；回退 data_dir 时为 None
    pub rel_path: Option<String>,
}

/// 附件文件名安全化（纯函数，可测）：取最后一段路径组件、替换 Windows 非法字符与
/// 控制字符、去尾部点/空格、限长保扩展名。空结果给兜底名。
fn ws_safe_filename(name: &str) -> String {
    // 只留最后一段组件：`..` 单独成段会在这里被丢掉，穿目录天然失败
    let last = name.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = last
        .chars()
        .map(|c| {
            let forbidden = matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
                || c.is_control();
            if forbidden { '_' } else { c }
        })
        .collect();
    // Windows：尾部点/空格无意义且会被系统吃掉
    let cleaned = cleaned.trim_end_matches(['.', ' ']).to_string();
    // 限长保扩展名：名字过长截短 stem，扩展名原样保留
    let cleaned = if cleaned.chars().count() > 80 {
        let stem_len = cleaned.rfind('.').map(|i| i).unwrap_or(cleaned.chars().count());
        let (stem, ext) = cleaned.split_at(stem_len);
        let keep = 80usize.saturating_sub(ext.chars().count()).max(1);
        let mut s: String = stem.chars().take(keep).collect();
        s.push_str(ext);
        s
    } else {
        cleaned
    };
    if cleaned.is_empty() || cleaned == "_" {
        "attachment".to_string()
    } else {
        cleaned
    }
}

/// 保存输入框拖入的附件（输入框文件支持优化）：解码 base64 → 写
/// `<工作空间>/files/<时间戳>_<安全化文件名>`；未激活工作空间回退 `<data_dir>/files/`。
/// 仅在发送时调用（拖入不写盘——用户可能拖了又删）。
#[tauri::command]
pub fn fs_save_attachment(
    app: AppHandle,
    state: State<'_, AppState>,
    name: String,
    data_b64: String,
) -> Result<WsSaved, String> {
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data_b64.as_bytes())
        .map_err(|e| format!("附件数据解码失败：{}", e))?;
    if bytes.len() > WS_ATTACH_MAX {
        return Err(format!(
            "附件 {} 共 {:.1}MB，超过 32MB 上限，未保存。",
            name,
            bytes.len() as f64 / (1024.0 * 1024.0)
        ));
    }
    // 目录：优先工作空间 files/，未激活回退 data_dir/files/（生成物回落语义）
    let (dir, rel_dir) = {
        let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
        match crate::config::active_workspace_path(&cfg) {
            Some(ws) => (std::path::PathBuf::from(ws).join("files"), Some("files")),
            None => {
                let d = crate::db::data_dir(&app, &cfg).join("files");
                (d, None)
            }
        }
    };
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建附件目录失败：{}", e))?;
    // 时间戳前缀天然防重名；毫秒段兜底同秒冲突
    let fname = format!(
        "{}_{}",
        chrono::Local::now().format("%Y%m%d_%H%M%S_%3f"),
        ws_safe_filename(&name)
    );
    let path = dir.join(&fname);
    std::fs::write(&path, &bytes).map_err(|e| format!("写入附件失败：{}", e))?;
    crate::events::emit_ws_mutated(&app);
    Ok(WsSaved {
        abs_path: path.to_string_lossy().into_owned(),
        rel_path: rel_dir.map(|r| format!("{}/{}", r, fname)),
    })
}

#[cfg(test)]
mod attachment_tests {
    use super::*;

    /// 路径穿越被剥掉：`..\..\evil.exe` 只留最后一段组件
    #[test]
    fn safe_filename_strips_traversal() {
        assert_eq!(ws_safe_filename(r"..\..\evil.exe"), "evil.exe");
        assert_eq!(ws_safe_filename("../../evil.exe"), "evil.exe");
        assert_eq!(ws_safe_filename("a/b/c report.pdf"), "c report.pdf");
    }

    /// Windows 非法字符与控制字符替换、尾部点空格去除
    #[test]
    fn safe_filename_replaces_forbidden() {
        assert_eq!(ws_safe_filename("a<b>:c?.txt"), "a_b__c_.txt");
        assert_eq!(ws_safe_filename("report. pdf "), "report. pdf"); // 中间点不动、尾空格去
        assert_eq!(ws_safe_filename("name..."), "name");
        assert_eq!(ws_safe_filename("x\u{0007}y.md"), "x_y.md");
    }

    /// 全非法输入给兜底名；超长保扩展名
    #[test]
    fn safe_filename_fallback_and_length() {
        assert_eq!(ws_safe_filename(".."), "attachment");
        assert_eq!(ws_safe_filename(""), "attachment");
        let long = format!("{}.txt", "字".repeat(100));
        let out = ws_safe_filename(&long);
        assert!(out.chars().count() <= 80);
        assert!(out.ends_with(".txt"));
    }
}

// ---------------------------------------------------------------- 文件管理器右键写操作
// 增删改（查=既有只读命令）。与读同一条 resolve_within 边界防线；根目录保护、
// 同名拒绝覆盖、目录删除 recursive 门控（前端 confirm 后才传 true）。

/// 解析结果是否就是工作空间根（rename/delete 的根保护）。
/// 双方都 canonicalize 后按分隔符对齐比较（与 file_io::within_root 同风格）。
fn is_ws_root(root: &std::path::Path, target: &std::path::Path) -> bool {
    let norm = |p: &std::path::Path| {
        p.canonicalize()
            .unwrap_or_else(|_| p.to_path_buf())
            .to_string_lossy()
            .replace('/', "\\")
            .to_lowercase()
    };
    norm(root) == norm(target)
}

/// 在 dir 下创建文件/目录（纯路径操作，可测）。已存在拒绝，不覆盖。
fn ws_create_entry(dir: &std::path::Path, name: &str, is_dir: bool) -> Result<std::path::PathBuf, String> {
    let safe = ws_safe_filename(name);
    if safe == "attachment" || safe.is_empty() {
        return Err(format!("名称「{}」无效。", name));
    }
    let target = dir.join(&safe);
    if target.exists() {
        return Err(format!("「{}」已存在，不覆盖。", safe));
    }
    if is_dir {
        std::fs::create_dir_all(&target).map_err(|e| format!("创建目录失败：{}", e))?;
    } else {
        std::fs::write(&target, b"").map_err(|e| format!("创建文件失败：{}", e))?;
    }
    Ok(target)
}

/// 重命名（只改最后一段名，父目录不动——天然不越界）。新名已存在拒绝。
fn ws_rename_entry(old: &std::path::Path, new_name: &str) -> Result<std::path::PathBuf, String> {
    if !old.exists() {
        return Err("条目不存在（可能已被删除或移动）。".to_string());
    }
    let safe = ws_safe_filename(new_name);
    if safe == "attachment" || safe.is_empty() {
        return Err(format!("名称「{}」无效。", new_name));
    }
    let parent = old
        .parent()
        .ok_or_else(|| "无法定位父目录。".to_string())?;
    let target = parent.join(&safe);
    if target.exists() {
        return Err(format!("「{}」已存在，不覆盖。", safe));
    }
    std::fs::rename(old, &target).map_err(|e| format!("重命名失败（文件被占用？）：{}", e))?;
    Ok(target)
}

/// 删除：文件直接删；目录必须 recursive=true（前端 confirm 后传），remove_dir_all
/// 失败（被占用/只读）原样报错。根目录在命令层拦截，不进这里。
fn ws_delete_entry(target: &std::path::Path, recursive: bool) -> Result<(), String> {
    if !target.exists() {
        return Err("条目不存在（可能已被删除或移动）。".to_string());
    }
    if target.is_dir() {
        if !recursive {
            return Err("删除目录需要 recursive（前端应先 confirm）。".to_string());
        }
        std::fs::remove_dir_all(target).map_err(|e| format!("删除目录失败（被占用？）：{}", e))
    } else {
        std::fs::remove_file(target).map_err(|e| format!("删除文件失败：{}", e))
    }
}

/// 新建文件/目录（rel_dir 相对工作空间根，"" = 根）。
#[tauri::command]
pub fn fs_create_workspace_entry(
    state: State<'_, AppState>,
    rel_dir: String,
    name: String,
    is_dir: bool,
) -> Result<WsSaved, String> {
    let root = ws_root(&state)?;
    let dir = crate::file_io::resolve_within(&root, &rel_dir)?;
    if !dir.is_dir() {
        return Err("目标位置不是目录。".to_string());
    }
    let path = ws_create_entry(&dir, &name, is_dir)?;
    let fname = path.file_name().map(|n| n.to_string_lossy().into_owned());
    Ok(WsSaved {
        abs_path: path.to_string_lossy().into_owned(),
        rel_path: fname.map(|n| {
            if rel_dir.trim().is_empty() {
                n
            } else {
                format!("{}/{}", rel_dir.trim().trim_end_matches('/'), n)
            }
        }),
    })
}

/// 重命名（rel 的最后一段改为 new_name）。
#[tauri::command]
pub fn fs_rename_workspace_entry(
    state: State<'_, AppState>,
    rel: String,
    new_name: String,
) -> Result<WsSaved, String> {
    let root = ws_root(&state)?;
    let target = crate::file_io::resolve_within(&root, &rel)?;
    if is_ws_root(&root, &target) {
        return Err("工作空间根不可重命名。".to_string());
    }
    let path = ws_rename_entry(&target, &new_name)?;
    // rel_path 由前端拿新名自己拼（rel 的父段 + 新名），这里只回绝对路径
    Ok(WsSaved {
        abs_path: path.to_string_lossy().into_owned(),
        rel_path: None,
    })
}

/// 删除（目录需 recursive=true，前端 confirm 后传）。
#[tauri::command]
pub fn fs_delete_workspace_entry(
    state: State<'_, AppState>,
    rel: String,
    recursive: bool,
) -> Result<(), String> {
    let root = ws_root(&state)?;
    let target = crate::file_io::resolve_within(&root, &rel)?;
    if is_ws_root(&root, &target) {
        return Err("工作空间根不可删除。".to_string());
    }
    ws_delete_entry(&target, recursive)
}

#[cfg(test)]
mod ctx_menu_tests {
    use super::*;

    /// 临时目录里走一遍 create → rename → delete 全链
    #[test]
    fn create_rename_delete_roundtrip() {
        let base = std::env::temp_dir().join(format!("qai_ctx_{}", std::process::id()));
        let dir = base.join(format!("t{}", std::time::SystemTime::now().elapsed().unwrap_or_default().subsec_nanos()));
        std::fs::create_dir_all(&dir).unwrap();
        // create 文件与目录
        let f = ws_create_entry(&dir, "note.md", false).unwrap();
        assert!(f.is_file());
        let sub = ws_create_entry(&dir, "sub", true).unwrap();
        assert!(sub.is_dir());
        // 同名拒绝
        assert!(ws_create_entry(&dir, "note.md", false).is_err());
        // rename 文件 + 同名拒绝
        let renamed = ws_rename_entry(&f, "renamed.md").unwrap();
        assert!(renamed.is_file());
        assert!(ws_rename_entry(&renamed, "sub").is_err());
        // 目录非递归删除被拒，递归删除成功
        assert!(ws_delete_entry(&sub, false).is_err());
        assert!(ws_delete_entry(&sub, true).is_ok());
        assert!(ws_delete_entry(&renamed, false).is_ok());
        assert!(!renamed.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 非法名（纯路径穿越段）被安全化拒绝
    #[test]
    fn create_rejects_bad_name() {
        let base = std::env::temp_dir().join(format!("qai_ctx2_{}", std::process::id()));
        let dir = base.join(format!("t{}", std::time::SystemTime::now().elapsed().unwrap_or_default().subsec_nanos()));
        std::fs::create_dir_all(&dir).unwrap();
        // ".." 经 ws_safe_filename 变兜底名 attachment——不会穿目录，但语义无用；
        // ws_create_entry 对兜底名直接拒绝
        assert!(ws_create_entry(&dir, "..", false).is_err());
        assert!(ws_create_entry(&dir, "", false).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// 用系统默认程序打开文件/目录（右键菜单与预览的「打开」）。
/// 走 Rust 侧 opener：此前前端直调插件 JS API，失败被 alert()（WebView 抑制的
/// 原生对话框）吞掉，表现为「一直没效果」；现在错误以字符串返回，必可见。
#[tauri::command]
pub fn open_path_externally(app: AppHandle, path: String) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt as _;
    app.opener()
        .open_path(path, None::<String>)
        .map_err(|e| format!("打开失败（系统无关联程序？）：{}", e))
}

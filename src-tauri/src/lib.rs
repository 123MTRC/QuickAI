mod agent;
pub mod chat;
pub mod commands_agent;
pub mod commands_app;
pub mod commands_conv;
pub mod commands_media;
mod config;
mod db;
mod kb;
mod commands_voice;
mod events;
mod library;
mod persist;
mod plugin;
mod presets;
mod provider;
mod router;
mod skill_io;
mod store;
mod tools;
mod file_io;
mod windowing;

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use config::AppConfig;

use serde_json::Value as Json;
use store::Conversation;
use tauri::menu::{MenuBuilder, MenuItemBuilder};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Manager, State, WindowEvent};
// 快捷键的注册与类型已随 register_hotkey 搬到 windowing.rs；
// 这里只剩 setup 里快捷键回调需要的 ShortcutState。
use tauri_plugin_global_shortcut::ShortcutState;

/// 侧边栏常驻时主窗口的外扩记录。
///
/// 宽度**不再写死 300**：要与侧边栏实际宽度一致，否则拖宽侧边栏后
/// 窗口只外扩 300、差额会挤掉聊天区的宽度（这是改它的直接原因）。
#[derive(Debug, Clone, Copy)]
pub struct PanelExpand {
    /// 已外扩的逻辑宽度（= 侧边栏实际宽度）
    pub width: f64,
    /// true = 向左生长（左缘左移、右缘不动）；false = 向右生长（左缘不动）
    pub grew_left: bool,
}

/// 面板停靠在哪一侧；后端据此决定"往哪边扩"。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelSide {
    Left,
    Right,
}

impl PanelSide {
    /// 从前端传来的字符串解析；只认 "right"，其余一律按左侧处理（保守降级）。
    pub fn parse(s: &str) -> PanelSide {
        if s.eq_ignore_ascii_case("right") {
            PanelSide::Right
        } else {
            PanelSide::Left
        }
    }
}

/// 两侧面板的外扩记账。左右各自独立，同时常驻时**叠加**。
///
/// 之所以要按侧分开记：收起时要知道"这一侧当初扩了多少、往哪边扩的"，
/// 才能原样退回；只记一个布尔值撑不住两侧同时常驻。
#[derive(Debug, Clone, Copy, Default)]
pub struct PanelSides {
    pub left: Option<PanelExpand>,
    pub right: Option<PanelExpand>,
}

impl PanelSides {
    pub fn get(&self, side: PanelSide) -> Option<PanelExpand> {
        match side {
            PanelSide::Left => self.left,
            PanelSide::Right => self.right,
        }
    }

    pub fn set(&mut self, side: PanelSide, v: Option<PanelExpand>) {
        match side {
            PanelSide::Left => self.left = v,
            PanelSide::Right => self.right = v,
        }
    }
}

pub struct AppState {
    pub config: Arc<Mutex<AppConfig>>,
    pub history: Arc<Mutex<Vec<Json>>>,
    pub conversations: Arc<Mutex<Vec<Conversation>>>,
    pub hotkey: Arc<Mutex<String>>,
    /// 失焦自动隐藏开关（与 AppConfig.auto_hide_on_blur 同步）
    pub auto_hide: Arc<Mutex<bool>>,
    /// 原生对话框（文件选择等）打开中：此时窗口失焦是预期的，不触发自动隐藏
    pub dialog_open: Arc<Mutex<bool>>,
    /// 两侧面板的外扩状态（按侧记录）。收起时才知道往哪边退多少。
    pub panel: Arc<Mutex<PanelSides>>,
    /// 最近一次窗口移动/缩放的时间戳。失焦隐藏判定时若刚移动过，说明正在
    /// 拖动窗口，不能隐藏（否则首次拖动也会被误关）。
    pub last_interact: Arc<Mutex<Option<std::time::Instant>>>,
    /// **取消当前这一轮生成**的标志。由 `cancel_turn` 置位，在流式读取 / agent 轮次 /
    /// 工具调用的间隙被检查；置位后停止后续动作，**但已生成的内容照常收尾落库**。
    ///
    /// 用 `AtomicBool` 而非 `Mutex<bool>`：读取发生在流式循环的热路径上，
    /// 再引入一把锁没有意义（还会带回锁中毒的可能）。同一时刻只可能有一轮在跑
    /// （前端 busy 期间禁止再发），所以一个全局布尔值足够。
    /// P2 子会话与父**共享**这一个标志：用户点停止 → 父子一起停（方案 §10.5）。
    pub cancel: Arc<AtomicBool>,
    /// 子会话并发闸（P2，方案 §10.5）：同批多个 spawn 并行时限制同时在跑的子会话数，
    /// 防止一次委派十个把 provider 打爆。拿不到槽位排队等（不失败）。
    pub spawn_permits: Arc<tokio::sync::Semaphore>,
    /// read_file 自动续读位置（§16.9）：key = "conv_id|路径"，value = (mtime 秒, 下一行号)。
    /// 内存态即可：丢了也就是重新从第一页读。
    pub read_pages: Arc<Mutex<HashMap<String, (u64, usize)>>>,
    /// 子会话生命周期注册表（P2b，§14.1）：child_id → 条目。
    /// 只在内存——重启后子会话记录仍在库，状态由 check_session 从产出推断。
    pub spawns: Arc<Mutex<HashMap<String, Arc<crate::agent::SpawnEntry>>>>,
    /// 进程启动时刻：用于"启动宽限期" —— 刚启动的一段时间内不自动隐藏（见下方失焦处理）。
    pub started: std::time::Instant,
    /// 启动后窗口**是否真正获得过焦点**。脚本/构建器启动的程序，焦点往往还在控制台或上一个窗口，
    /// 于是"显示一下就失焦"——这不是用户点到了窗口外，绝不能据此隐藏。
    /// 没被真正聚焦过的窗口一律不自动隐藏（用户本来就是靠快捷键唤它的）。
    pub focused_once: Arc<Mutex<bool>>,
    /// 等待用户确认的工具调用：审批 id → 条目（通道 + 工具名 + 会话树根）。
    /// 前端弹窗后由 `approve_tool` 回话；「本会话内允许」按条目里的信息记放行。
    pub approvals: Arc<Mutex<HashMap<String, agent::ApprovalPending>>>,
    /// 审批 id 的自增序号（保证唯一，不会串到别的调用上）
    pub approval_seq: Arc<Mutex<u64>>,
    /// 等待用户回答的交互卡片（工具第二批）：present_id → 回复通道。
    /// 与 approvals 同款的一次性 oneshot 注册表：resolve_interactive 取走即销毁，
    /// 超时/停止后由工具侧清除，迟到的回话得到「已失效」。
    pub presents: Arc<Mutex<HashMap<String, tokio::sync::oneshot::Sender<Option<String>>>>>,
    /// 会话级工具放行（会话级工具放行设计）：**会话树根 conv_id** → 已放行工具键
    /// （"source/name"）。纯内存：重启即清零恢复逐次询问（安全默认）；持久放行走
    /// 设置页逐工具开关。子会话审批时沿 parent_id 上溯记到根——整棵会话树共享
    /// 一份放行（D4 继承，用户裁定）。
    pub conv_tool_grants: Arc<Mutex<HashMap<String, std::collections::HashSet<String>>>>,
    /// 插件宿主：发现的插件 + 已拉起的 sidecar
    pub plugins: Arc<Mutex<plugin::PluginHost>>,
}
/// 若目标 provider 是插件，按需拉起它的 sidecar 并等端口就绪（懒启动）。
/// 核心不关心插件是什么，只知道它起来后就是一个 OpenAI 兼容地址。
pub(crate) async fn ensure_plugin_ready(
    app: &AppHandle,
    state: &State<'_, AppState>,
    provider_id: &str,
    model: &str,
) -> Result<(), String> {
    ensure_host_ready(app, &state.plugins, provider_id, model).await
}

/// 同上，但不依赖 Tauri State，方便在后台任务里用
async fn ensure_host_ready(
    app: &AppHandle,
    host: &Arc<Mutex<plugin::PluginHost>>,
    provider_id: &str,
    model: &str,
) -> Result<(), String> {
    let port = {
        let mut host = host.lock().unwrap_or_else(|e| e.into_inner());
        host.spawn_if_needed(provider_id, model)?
    };

    let Some(port) = port else {
        return Ok(())
    };

    // 进程刚拉起：先推一次状态（running=true，但模型可能还在加载，ready 暂为 false）
    events::emit_plugin_status(app, host);

    // 等 sidecar 就绪：本地模型加载可能较慢
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(90);
    loop {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            break;
        }

        // 进程若已经退出，立刻带日志报错，不再干等
        let (dead, tail) = {
            let mut h = host.lock().unwrap_or_else(|e| e.into_inner());
            (
                h.exited(provider_id),
                h.log_tail(provider_id, 25).unwrap_or_default(),
            )
        };
        if dead == Some(true) {
            return Err(format!(
                "插件进程启动后立即退出了。sidecar 日志：\n{}",
                tail
            ))
        }

        if tokio::time::Instant::now() >= deadline {
            let tail = {
                let h = host.lock().unwrap_or_else(|e| e.into_inner());
                h.log_tail(provider_id, 25).unwrap_or_default()
            };
            return Err(format!(
                "插件服务启动超时（端口 {}）。sidecar 日志：\n{}",
                port, tail
            ))
        }
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    }

    // 端口就绪：再推一次状态（ready=true）
    events::emit_plugin_status(app, host);
    Ok(())
}

/// 插件 provider 只在运行时存在（不落盘），取服务配置时必须把它们也算进去，
/// 否则能力槽指向 plugin:xxx 时会找不到对应服务。
pub(crate) fn find_provider(
    state: &State<'_, AppState>,
    id: &str,
) -> Result<config::ProviderConfig, String> {
    {
        let cfg = state.config.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(p) = cfg.providers.iter().find(|x| x.id == id) {
            return Ok(p.clone())
        }
    }
    let host = state.plugins.lock().unwrap_or_else(|e| e.into_inner());
    plugin::providers_of(&host.plugins)
        .into_iter()
        .find(|p| p.id == id)
        .ok_or_else(|| "找不到对应的服务配置".to_string())
}
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        // 用系统默认程序打开文件（工作空间文件管理器的「打开」按钮，D3）
        .plugin(tauri_plugin_opener::init())
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, _shortcut, event| {
                    if event.state() == ShortcutState::Pressed {
                        windowing::toggle_window(app);
                    }
                })
                .build(),
        )
        // 单实例：已运行时再启动 exe 不会开第二个进程，而是唤出已存在的窗口
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            if let Some(win) = app.get_webview_window("main") {
                let _ = win.show();
                let _ = win.set_focus();
            }
        }))
        .invoke_handler(tauri::generate_handler![
            commands_app::get_config,
            commands_app::save_config,
            commands_app::save_workspaces,
            chat::send_message,
            commands_app::set_hotkey,
            commands_conv::clear_history,
            commands_media::list_models,
            commands_media::generate_image,
            commands_media::generate_video,
            commands_conv::list_conversations,
            commands_conv::create_conversation,
            commands_conv::update_conversation,
            commands_conv::delete_conversation,
            commands_conv::clear_conversation,
            commands_conv::clear_plan,
            commands_conv::cleanup_child_sessions,
            commands_app::list_all_memories,
            commands_app::delete_memory,
            commands_app::fs_list_workspace_dir,
            commands_app::fs_read_workspace_file,
            commands_app::fs_save_attachment,
            commands_app::fs_create_workspace_entry,
            commands_app::fs_rename_workspace_entry,
            commands_app::fs_delete_workspace_entry,
            commands_app::open_path_externally,
            commands_media::generate_embedding,
            commands_voice::speak,
            commands_voice::voice_audio,
            commands_voice::voice_cleanup,
            commands_voice::stt_transcribe,
            commands_conv::create_turn,
            commands_conv::append_step,
            commands_conv::add_out,
            commands_conv::finalize_turn,
            commands_conv::reset_turn,
            chat::regenerate_chat,
            commands_app::list_plugin_models,
            commands_app::plugin_status,
            commands_app::start_plugin,
            commands_app::open_log_window,
            commands_app::open_log_externally,
            commands_app::stop_plugin,
            commands_app::restart_plugin,
            commands_app::rescan_plugins,
            commands_app::save_plugin_config,
            commands_agent::list_tools,
            windowing::set_panel_docked,
            windowing::set_always_on_top,
            windowing::set_dialog_open,
            windowing::hide_window,
            skill_io::import_skill_files,
            commands_app::list_skills,
            commands_app::save_skills,
            commands_app::list_prompts,
            commands_app::save_prompts,
            commands_app::set_data_dir,
            commands_agent::set_tool_config,
            commands_app::export_conversations,
            commands_app::create_backup,
            commands_agent::approve_tool,
            commands_agent::revoke_tool_grants,
            commands_agent::list_tool_grants,
            commands_agent::cancel_turn,
            commands_agent::resolve_interactive,
            commands_app::portable_mode,
            commands_app::list_image_host_presets,
            windowing::set_window_left_edge,
            windowing::set_window_right_edge,
            windowing::set_window_min_width
        ])
        .setup(|app| {
            let boot = std::time::Instant::now();
            let handle = app.handle().clone();
            let mut cfg = config::load(&handle);

            // 扫描插件目录：扫不到就等于不存在，核心不加载任何推理相关的东西
            let root = plugin::plugins_root();
            let found = plugin::scan(&root);
            if !found.is_empty() {
                eprintln!(
                    "[quickai] 发现 {} 个插件：{}",
                    found.len(),
                    found
                        .iter()
                        .map(|p| p.manifest.id.clone())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }

            // 清单里勾了"跟随程序启动"的插件：后台拉起，不阻塞窗口显示
            let autostart: Vec<(String, String)> = found
                .iter()
                .filter(|p| p.manifest.autostart && p.manifest.enabled)
                .map(|p| {
                    let prov = plugin::provider_id_of(&p.manifest.id);
                    let model = cfg.model_for(&prov);
                    (prov, model)
                })
                .collect();

            let plugins = Arc::new(Mutex::new(plugin::PluginHost::new(found.clone())));
            // 迁移（§19.2，一次性）：config.json 里遗留的插件配置 → 各插件目录
            // （已存在 per-plugin 文件的不覆盖），然后从主配置移除。
            // 插件本体已不存在的条目保留在 legacy 里（回退余地），镜像会覆盖掉。
            {
                let host = plugins.lock().unwrap_or_else(|e| e.into_inner());
                let mut migrated = 0usize;
                let mut legacy = cfg.plugin_cfg.clone();
                let mut migrated_ids: Vec<String> = Vec::new();
                for p in host.plugins.iter() {
                    let Some(pc) = legacy.get(&p.manifest.id) else {
                        continue;
                    };
                    let target = plugin::cfg_path(&p.dir);
                    if !target.exists() {
                        if let Err(e) = plugin::save_plugin_cfg_file(&p.dir, pc) {
                            config::log_line(&handle, &format!("cfg-migrate: {} 写入失败：{}", p.manifest.id, e));
                            continue;
                        }
                        migrated += 1;
                        migrated_ids.push(p.manifest.id.clone());
                    }
                }
                for id in &migrated_ids {
                    legacy.remove(id);
                }
                cfg.plugin_cfg = legacy;
                if migrated > 0 {
                    config::log_line(&handle, &format!("cfg-migrate: {} 条插件配置已迁入各自插件目录", migrated));
                }
            }
            // 从各插件目录加载用户配置并应用（§19.3）：存储真源是 per-plugin 文件
            let per_plugin = {
                let mut map = std::collections::HashMap::new();
                for p in found.iter() {
                    map.insert(p.manifest.id.clone(), plugin::load_plugin_cfg(&p.dir));
                }
                map
            };
            plugins.lock().unwrap_or_else(|e| e.into_inner()).apply_cfg(&per_plugin);

            // 对话在 conversations.db、技能/提示词在独立文件，根目录由 cfg.data_dir 决定（可搬到别的盘）。
            // 必须在 load_all 之前初始化；失败不能让应用起不来，只记日志并回退空列表。
            if let Err(e) = db::init(&handle, &cfg) {
                config::log_line(&handle, &format!("db: 初始化失败，内容库将为空：{}", e));
            }
            // 在途并发闸上限（§16.4）：从配置初始化（改动重启生效）
            provider::init_llm_gate(cfg.agent.max_concurrent_llm);
            // 知识库（§18）：独立 knowledge.db（用户策展的源数据）。
            if let Err(e) = kb::kb_init(&handle, &cfg) {
                config::log_line(&handle, &format!("kb: 初始化失败，知识库不可用：{}", e));
            }
            kb::kb_log_init(&handle, &Ok(()));
            // 常驻记忆（阶段 3）：独立 memory.db（派生库，与源分文件）。
            // 失败同样只记日志——记忆缺席不应影响对话。
            if let Err(e) = db::mem_init(&handle, &cfg) {
                config::log_line(&handle, &format!("db: 记忆库初始化失败，记忆功能不可用：{}", e));
            }
            // 一次性迁移：旧版本的 config.json 里带着技能库 / 提示词库，落成独立文件
            commands_app::migrate_libs_from_config(&handle);

            app.manage(AppState {
                config: Arc::new(Mutex::new(cfg.clone())),
                history: Arc::new(Mutex::new(Vec::new())),
                conversations: Arc::new(Mutex::new(store::load_all(&handle))),
                hotkey: Arc::new(Mutex::new(String::new())),
                auto_hide: Arc::new(Mutex::new(cfg.auto_hide_on_blur)),
                dialog_open: Arc::new(Mutex::new(false)),
                // 若上次退出时是常驻态，窗口此刻已经按**外扩后的**几何还原了，
                // 必须把 expanded 对齐成"已外扩"，否则重启后第一次「取消常驻」
                // 会因幂等判断（open=false 与 prev=None 相等）直接 return、窗口缩不回去。
                // 生长方向已无从得知（不写盘）。按"左扩"还原 —— 它是开面板时的默认路径
                // （左边没空间才回落右扩），按它回退才能让**右缘不动、聊天区不位移**。
                // 记账对齐"窗口此刻的实际几何"：上次退出时常驻的那一侧，
                // 此刻已经按外扩后的几何还原了，必须记为已外扩，
                // 否则重启后第一次取消常驻会因幂等判断直接 return、窗口缩不回去。
                panel: Arc::new(Mutex::new(PanelSides {
                    left: if cfg.pinned {
                        Some(PanelExpand {
                            width: cfg.sidebar_w.unwrap_or(300) as f64,
                            grew_left: true,
                        })
                    } else {
                        None
                    },
                    right: if cfg.right_pinned {
                        Some(PanelExpand {
                            // 兜底值与前端 RIGHT_WIDTH 保持一致（440）；360 已低于右侧下限
                            width: cfg.right_w.unwrap_or(440) as f64,
                            grew_left: false,
                        })
                    } else {
                        None
                    },
                })),
                last_interact: Arc::new(Mutex::new(None)),
                cancel: Arc::new(AtomicBool::new(false)),
                // 3 = 方案 §10.9 推荐①：单人桌面 + 个人 API 限额下比 libr-agent 的 4 更稳
                spawn_permits: Arc::new(tokio::sync::Semaphore::new(3)),
                spawns: Arc::new(Mutex::new(HashMap::new())),
                read_pages: Arc::new(Mutex::new(HashMap::new())),
                started: boot,
                focused_once: Arc::new(Mutex::new(false)),
                approvals: Arc::new(Mutex::new(HashMap::new())),
                approval_seq: Arc::new(Mutex::new(0)),
                presents: Arc::new(Mutex::new(HashMap::new())),
                conv_tool_grants: Arc::new(Mutex::new(HashMap::new())),
                plugins: plugins.clone(),
            });

            // 插件配置镜像（§19.3）：per-plugin 文件是存储真源，
            // 这里放入内存镜像——前端经 config.plugin_cfg 读取的契约不变
            app.state::<AppState>()
                .config
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .plugin_cfg = per_plugin.clone();

            // 启动后台任务：先回收上次残留的 sidecar 端口（崩溃/强杀后的孤儿进程），
            // 再按需拉起"跟随程序启动"的插件。放进后台，避免阻塞 setup 导致启动白屏；
            // 清理在前、拉起在后，避免两者争抢同一端口的竞态。
            let bg_plugins = plugins.clone();
            let bg_autostart = autostart;
            let app_for_bg = handle.clone();
            tauri::async_runtime::spawn(async move {
                bg_plugins.lock().unwrap_or_else(|e| e.into_inner()).cleanup_orphans();
                for (prov, model) in bg_autostart {
                    if model.trim().is_empty() {
                        continue
                    }
                    if let Err(e) = ensure_host_ready(&app_for_bg, &bg_plugins, &prov, &model).await {
                        eprintln!("[quickai] 插件跟随启动失败 {}: {}", prov, e);
                    }
                }
            });

            if let Err(e) = windowing::register_hotkey(&handle, &cfg.hotkey) {
                eprintln!("[quickai] {}", e);
            }

            // 点关闭按钮时隐藏到托盘，而不是退出
            if let Some(win) = app.get_webview_window("main") {
                // 应用"窗口置顶"设置（开启后永不在最前、失焦也不隐藏）
                let _ = win.set_always_on_top(cfg.always_on_top);
                // 背景色设成 UI 底色 + 开系统层双缓冲：减轻拖边缘 resize 时的黑白边与内容抖动
                windowing::apply_resize_flicker_fixes(&win);
                // 还原记住的窗口几何（位置/尺寸）。setup 阶段直接 set_size/set_position
                // 常被忽略，故延迟到窗口就绪后再应用；pinned 时 win_w 已是外扩后的整体
                // 宽度，直接设置即可（无需再加 300）。
                // 注意：无论上次关闭时是主窗口还是折叠小窗，重启一律以主窗口形态启动
                // （忽略 cfg.collapsed），避免一开机就停在迷你小条、且标题栏/内容错位。
                // 折叠态为前端固定默认最小尺寸，不依赖配置；只还原主窗几何（win_w/win_h + win_x/win_y）。
                let gw = win.clone();
                let log_handle = app.handle().clone();
                let g = (
                    cfg.win_x,
                    cfg.win_y,
                    cfg.win_w,
                    cfg.win_h,
                    cfg.pinned,
                );
                tauri::async_runtime::spawn(async move {
                    std::thread::sleep(std::time::Duration::from_millis(250));
                    let (wx, wy, wwd, wht, _pinned) = g;
                    let _ = gw.set_min_size(Some(tauri::Size::Logical(tauri::LogicalSize::new(360.0, 400.0))));

                    // 目标一律换算成**物理像素**再比较：set_size(Logical) 要经 round(逻辑×缩放)，
                    // 读回再 /缩放 取整不是"不动点"，分数缩放下就表现为"每次启动差一点"（§7.11 第 1 条）。
                    let scale = gw.scale_factor().unwrap_or(1.0);
                    let remembered: Option<(u32, u32)> = match (wwd, wht) {
                        (Some(wd), Some(ht)) => Some((wd, ht)),
                        _ => None,
                    };
                    // 读的这一侧也要兜底：配置里若已经存进了异常值（历史上最小化时被写入的
                    // 144x19 就是这样进来的），照样还原就会开成一条标题栏。
                    // 小于窗口最小尺寸（360x400 逻辑）的一律视为脏数据，回退初始默认尺寸。
                    let usable = remembered.filter(|&(w, h)| w >= 300 && h >= 250);
                    let target: (u32, u32) = usable.unwrap_or((
                        (470.0 * scale).round() as u32,
                        (660.0 * scale).round() as u32,
                    ));
                    config::log_line(
                        &log_handle,
                        &format!(
                            "startup: 目标 {}x{}（物理）缩放={:.2} 来源={}",
                            target.0,
                            target.1,
                            scale,
                            match remembered {
                                None => "初始默认尺寸",
                                Some(_) if usable.is_none() => "记住的尺寸（异常偏小，已忽略）",
                                Some(_) => "记住的尺寸",
                            }
                        ),
                    );
                    let size = tauri::Size::Physical(tauri::PhysicalSize::new(target.0, target.1));

                    // 目标位置：记住了且非哨兵坐标（最小化/隐藏时 OS 回报 -32000）→ 还原；
                    // 否则不动，由 Tauri 用 conf 的 center 决定（首次运行居中）。
                    let target_pos: Option<tauri::Position> = if let (Some(x), Some(y)) = (wx, wy) {
                        if x > -30000 && y > -30000 {
                            Some(tauri::Position::Physical(tauri::PhysicalPosition::new(x, y)))
                        } else {
                            None
                        }
                    } else {
                        None
                    };

                    // 量一次：内部尺寸（客户区）与外部尺寸（含边框/阴影）都记，
                    // 只有内部尺寸能与 set_size 的目标值直接比较（§7.11 第 2 条）。
                    let measure = |tag: &str| -> Option<(u32, u32)> {
                        let inner = gw.inner_size().ok();
                        let outer = gw.outer_size().ok();
                        config::log_line(
                            &log_handle,
                            &format!(
                                "startup: {} 内={} 外={}",
                                tag,
                                inner
                                    .as_ref()
                                    .map(|s| format!("{}x{}", s.width, s.height))
                                    .unwrap_or_else(|| "?".to_string()),
                                outer
                                    .as_ref()
                                    .map(|s| format!("{}x{}", s.width, s.height))
                                    .unwrap_or_else(|| "?".to_string())
                            ),
                        );
                        inner.map(|s| (s.width, s.height))
                    };

                    let _ = gw.set_size(size);
                    if let Some(p) = target_pos {
                        let _ = gw.set_position(p);
                    }
                    measure("隐藏态-设置后");

                    // 窗口以 visible:false 创建，上面几何调整在隐藏态完成，这里一次性显示。
                    let _ = gw.show();
                    let _ = gw.set_focus();

                    // Windows 已知坑：decorations:false + 创建时 visible:false 的窗口，
                    // 隐藏态下的 set_size/set_position **偶发被忽略** —— 这正是"偶尔塌成标题栏大小"的成因。
                    // 旧代码靠"show() 后再补一次"赌运气：不校验，也不知道到底生效没有。
                    // 现在改为量一次、不符就重试，直到落定（最多 10 次、约 600ms），并把每次结果记进日志。
                    let mut final_inner: Option<(u32, u32)> = None;
                    for attempt in 0..10 {
                        let _ = gw.set_size(size);
                        if let Some(p) = target_pos {
                            let _ = gw.set_position(p);
                        }
                        if let Some((cw, ch)) = measure(&format!("显示后-第{}次", attempt + 1)) {
                            final_inner = Some((cw, ch));
                            let ok = (cw as i64 - target.0 as i64).abs() <= 2
                                && (ch as i64 - target.1 as i64).abs() <= 2;
                            if ok {
                                break;
                            }
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
                    }
                    config::log_line(
                        &log_handle,
                        &format!(
                            "startup: 落定 {}（目标 {}x{}）{}",
                            final_inner
                                .map(|(w, h)| format!("{}x{}", w, h))
                                .unwrap_or_else(|| "未知".to_string()),
                            target.0,
                            target.1,
                            match final_inner {
                                Some((w, h))
                                    if (w as i64 - target.0 as i64).abs() <= 2
                                        && (h as i64 - target.1 as i64).abs() <= 2 =>
                                {
                                    "→ 一致"
                                }
                                _ => "→ 不一致（窗口尺寸会不对）",
                            }
                        ),
                    );

                    // 再等一秒复量一次：若此时被改小/改大，说明是**前端**（常驻外扩、onResized 回写等）
                    // 在启动后动的手，而不是 Rust 还原没生效——这两者的修法完全不同，必须分清。
                    tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
                    if let Some((w, h)) = measure("启动1秒后") {
                        if (w as i64 - target.0 as i64).abs() > 2
                            || (h as i64 - target.1 as i64).abs() > 2
                        {
                            config::log_line(
                                &log_handle,
                                "startup: 注意 —— 还原已落定但 1 秒后尺寸变了，改动来自前端或用户操作",
                            );
                        }
                    }
                });
                let w = win.clone();
                let app_h = app.handle().clone();
                win.on_window_event(move |event| {
                    match event {
                        WindowEvent::CloseRequested { api, .. } => {
                            api.prevent_close();
                            windowing::persist_geom(&app_h);
                            let _ = w.hide();
                        }
                        // 记录最近一次移动/缩放时间，供失焦隐藏判定区分"正在拖动窗口"
                        WindowEvent::Moved(_) | WindowEvent::Resized(_) => {
                            if let Some(state) = app_h.try_state::<AppState>() {
                                *state.last_interact.lock().unwrap_or_else(|e| e.into_inner()) =
                                    Some(std::time::Instant::now());
                            }
                        }
                        WindowEvent::Focused(focused) => {
                            if *focused {
                                // 记下"用户/系统真的把焦点给过这个窗口"——之后才允许失焦隐藏
                                if let Some(state) = app_h.try_state::<AppState>() {
                                    *state.focused_once.lock().unwrap_or_else(|e| e.into_inner()) = true;
                                }
                                return;
                            }
                            if !*focused {
                                // 原生对话框（文件选择等）打开期间，窗口失焦是预期的，
                                // 直接跳过自动隐藏，否则配置面板会被藏到托盘后面
                                if app_h
                                    .try_state::<AppState>()
                                    .map(|s| *s.dialog_open.lock().unwrap_or_else(|e| e.into_inner()))
                                    .unwrap_or(false)
                                {
                                    return;
                                }
                                // 启动瞬间不该隐藏：脚本/构建器启动的程序，焦点还在控制台或上一个
                                // 窗口，于是"显示一下就失焦"。这不是用户点到了窗口外，隐藏会让窗口
                                // 一闪就没（用户还得再按一次快捷键）。两道闸：
                                //   1) 启动宽限期 1500ms 内不隐藏；
                                //   2) 从未真正获得过焦点的窗口，永远不因失焦而隐藏。
                                if let Some(state) = app_h.try_state::<AppState>() {
                                    if state.started.elapsed()
                                        < std::time::Duration::from_millis(1500)
                                    {
                                        config::log_line(
                                            &app_h,
                                            "blur: 启动宽限期内，忽略失焦隐藏",
                                        );
                                        return;
                                    }
                                    if !*state.focused_once.lock().unwrap_or_else(|e| e.into_inner()) {
                                        config::log_line(
                                            &app_h,
                                            "blur: 窗口从未获得过焦点，忽略失焦隐藏",
                                        );
                                        return;
                                    }
                                }
                                // 失焦自动隐藏（仅当用户开启）：点击到窗口外才收起。
                                // 拖动/缩放窗口时，按下标题栏的瞬间会短暂失焦，但焦点很快回到
                                // 本窗口；若一失焦就立刻隐藏，会连移动窗口都做不到。因此延迟一小
                                // 段时间再判断，满足以下任一条件都不隐藏：
                                //   1) 刚移动/缩放过（250ms 内）→ 正在拖动窗口；
                                //   2) 延迟后已重新获得焦点（拖动中）；
                                //   3) 光标仍在窗口矩形内（含标题栏/边框）。
                                // 三者都失败（真正点到了窗口外）才收起。
                                let auto = app_h
                                    .try_state::<AppState>()
                                    .map(|s| *s.auto_hide.lock().unwrap_or_else(|e| e.into_inner()))
                                    .unwrap_or(false);
                                if auto {
                                    let w2 = w.clone();
                                    let app_h2 = app_h.clone();
                                    std::thread::spawn(move || {
                                        std::thread::sleep(std::time::Duration::from_millis(160));
                                        // 窗口置顶时不隐藏：固定在屏幕上
                                        if w2.is_always_on_top().unwrap_or(false) {
                                            return;
                                        }
                                        if let Some(state) = app_h2.try_state::<AppState>() {
                                            if let Some(t) = *state.last_interact.lock().unwrap_or_else(|e| e.into_inner()) {
                                                if t.elapsed()
                                                    < std::time::Duration::from_millis(250)
                                                {
                                                    return;
                                                }
                                            }
                                        }
                                        if w2.is_focused().unwrap_or(true) {
                                            return;
                                        }
                                        if windowing::cursor_in_window(&w2) {
                                            return;
                                        }
                                        windowing::persist_geom(&app_h2);
                                        let _ = w2.hide();
                                    });
                                }
                            }
                        }
                        _ => {}
                    }
                });
            }

            let toggle_item = MenuItemBuilder::with_id("toggle", "显示/隐藏").build(app)?;
            let quit_item = MenuItemBuilder::with_id("quit", "退出").build(app)?;
            let menu = MenuBuilder::new(app)
                .items(&[&toggle_item, &quit_item])
                .build()?;

            let mut tray = TrayIconBuilder::new()
                .tooltip("QuickAI")
                .menu(&menu)
                .on_menu_event(|app, event| match event.id().as_ref() {
                    "toggle" => windowing::toggle_window(app),
                    "quit" => {
                        // 退出前收干净插件 sidecar
                        if let Some(st) = app.try_state::<AppState>() {
                            st.plugins.lock().unwrap_or_else(|e| e.into_inner()).stop_all();
                        }
                        app.exit(0);
                    }
                    _ => {}
                });

            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            let _tray = tray.build(app)?;

            Ok(())
        })
        // 任何退出路径（托盘退出 / 系统关机 / 异常）都先收干净插件 sidecar，
        // 避免本地推理等服务进程残留占用端口、空耗资源。托盘"退出"里已显式 stop_all，
        // 这里再兜一层，覆盖所有退出来源。
        .build(tauri::generate_context!())
        .expect("启动 QuickAI 失败")
        .run(|app, event| {
            if matches!(
                event,
                tauri::RunEvent::ExitRequested { .. } | tauri::RunEvent::Exit { .. }
            ) {
                if let Some(state) = app.try_state::<AppState>() {
                    state.plugins.lock().unwrap_or_else(|e| e.into_inner()).stop_all();
                }
                // 退出前把对话库的 WAL 落回主库：否则 -wal 会一直堆着，
                // 备份/迁移时容易只拷 conversations.db 而漏掉未落盘的提交
                db::checkpoint();
            }
        });
}

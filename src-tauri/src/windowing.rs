//! 窗口相关：显隐、几何持久化、快捷键、面板停靠外扩与置顶。
//!
//! 从 `lib.rs` 拆出（计划见 `docs/巨石文件拆分计划.md`）。
//! 这一块是全项目坑最密的地方（`DEVELOPMENT` §7.11 / §7.12 / §7.15），
//! 单独成文件后，改窗口行为不用再在两千多行的文件里翻找。
//!
//! 本轮只做搬运：位置变了，逻辑一行未改。

use tauri::{AppHandle, Manager, State};

use crate::{config, AppState, PanelExpand, PanelSide};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut};


pub(crate) fn toggle_window(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        if win.is_visible().unwrap_or(false) {
            persist_geom(app);
            let _ = win.hide();
        } else {
            let _ = win.show();
            let _ = win.set_focus();
        }
    }
}

/// 把当前窗口位置/尺寸记回配置（常驻时减去外扩的 300，避免下次启动重复外扩）
/// 只把当前窗口**位置**记回配置。
/// 尺寸刻意不在这里写：首次运行没有记住的尺寸时，窗口就用 tauri.conf.json 里的初始尺寸；
/// 之后由前端在用户真实调整（缩放/移动）时用目标值写入。
/// 不再做"当前尺寸兜底写入"——那会在窗口尚未还原、甚至还未显示时把当时的尺寸写死，
/// 也不再做任何"尺寸是否合理"的猜测判断。
pub(crate) fn persist_geom(app: &AppHandle) {
    let Some(win) = app.get_webview_window("main") else {
        return;
    };
    let Ok(pos) = win.outer_position() else {
        return;
    };
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    let mut cfg = state.config.lock().unwrap_or_else(|e| e.into_inner()).clone();
    // 窗口被最小化/隐藏时，OS 会回报 (-32000,-32000) 这类屏幕外哨兵坐标；
    // 若存盘并在下次启动 set_position，窗口就跑到屏幕外"消失"。故哨兵坐标不写位置。
    if pos.x > -30000 && pos.y > -30000 {
        cfg.win_x = Some(pos.x);
        cfg.win_y = Some(pos.y);
    }
    config::log_line(
        app,
        &format!(
            "persist_geom: 只写位置 pos=({},{})；尺寸保持 {:?}x{:?}（尺寸只由前端调整时写入）",
            pos.x, pos.y, cfg.win_w, cfg.win_h
        ),
    );
    let _ = config::save(app, &cfg, "persist_geom");
}

/// 关闭按钮用：先记几何再隐藏到托盘（Alt+F4 走 CloseRequested 也已记录）
#[tauri::command]
pub fn hide_window(app: AppHandle) -> Result<(), String> {
    persist_geom(&app);
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.hide();
    }
    Ok(())
}

/// 判断当前光标是否落在窗口矩形内（含标题栏边框）。
/// 用于失焦自动隐藏：拖动/缩放窗口时会瞬间失焦，但光标仍在窗口范围内，
/// 此时不应隐藏，否则连移动窗口都做不了。
pub(crate) fn cursor_in_window(win: &tauri::WebviewWindow) -> bool {
    let Ok(cp) = win.cursor_position() else {
        return true // 取不到坐标就保守地认为在窗口内，不隐藏
    };
    let Ok(ip) = win.inner_position() else {
        return true;
    };
    let Ok(op) = win.outer_position() else {
        return true;
    };
    let Ok(os) = win.outer_size() else {
        return true;
    };
    // 全局光标坐标 = webview 全局位置 + 相对 webview 的光标位置
    let gx = ip.x as f64 + cp.x;
    let gy = ip.y as f64 + cp.y;
    gx >= op.x as f64
        && gy >= op.y as f64
        && gx <= op.x as f64 + os.width as f64
        && gy <= op.y as f64 + os.height as f64
}

pub(crate) fn register_hotkey(app: &AppHandle, hotkey: &str) -> Result<(), String> {
    let state = app.state::<AppState>();
    let old: String = state.hotkey.lock().unwrap_or_else(|e| e.into_inner()).clone();

    if !old.is_empty() {
        if let Ok(sc) = old.parse::<Shortcut>() {
            let _ = app.global_shortcut().unregister(sc);
        }
    }

    let sc = hotkey
        .parse::<Shortcut>()
        .map_err(|e| format!("快捷键格式无效：{}", e))?;
    app.global_shortcut()
        .register(sc)
        .map_err(|e| format!("快捷键注册失败：{}", e))?;

    *state.hotkey.lock().unwrap_or_else(|e| e.into_inner()) = hotkey.to_string();
    Ok(())
}



/// 窗口宽度下限 = 聊天区最小宽度 + 所有**已停靠**面板宽度之和。
///
/// 常驻面板越多，窗口能缩到的最小宽度就越大 —— 这样"非常驻时窗口也缩不到
/// 聊天区没法用的程度"。
/// 把主窗口宽度增减 `delta` 逻辑像素（正 = 变宽），并按侧平移对应的边。
///
/// 位置补偿按**实际变化量**（clamp 后的差值）算，不是按请求量 ——
/// `set_size` 会被 min 宽夹紧，按请求量补会把窗口挪偏。
fn resize_main_window(
    window: &tauri::Window,
    delta: f64,
    side: PanelSide,
    min_width: f64,
) -> Result<(), String> {
    let scale = window.scale_factor().map_err(|e| e.to_string())?;
    let phys = window.inner_size().map_err(|e| e.to_string())?;
    let w = phys.width as f64 / scale;
    let h = phys.height as f64 / scale;
    let new_w = (w + delta).max(min_width.max(360.0));
    let applied = new_w - w;
    window
        .set_size(tauri::Size::Logical(tauri::LogicalSize::new(new_w, h)))
        .map_err(|e| e.to_string())?;
    // 左侧：外侧边（左缘）向外侧移动，让分界线（内侧边）原地不动
    // 右侧：位置不动，右缘随宽度自动外移，分界线同样原地不动
    if side == PanelSide::Left && applied.abs() >= 0.5 {
        if let Ok(pos) = window.outer_position() {
            let _ = window.set_position(tauri::Position::Physical(
                tauri::PhysicalPosition::new(
                    (pos.x as f64 - applied * scale).round() as i32,
                    pos.y,
                ),
            ));
        }
    }
    Ok(())
}

/// 拖动**分界线**（面板内侧那条边）：只改面板宽度、不动窗口。
/// 分界线同时是聊天区靠面板那一侧的边界，所以它自然跟随鼠标。
#[tauri::command]
pub fn set_window_left_edge(
    window: tauri::Window,
    delta: f64,
    min_width: f64,
) -> Result<(), String> {
    // 鼠标右移（delta > 0）→ 分界线右移 → 聊天区变窄
    resize_main_window(&window, -delta, PanelSide::Left, min_width)
}

/// 右侧面板的分界线（面板内侧 = 它的左缘），与左侧对称。
#[tauri::command]
pub fn set_window_right_edge(
    window: tauri::Window,
    delta: f64,
    min_width: f64,
) -> Result<(), String> {
    // 鼠标右移 → 聊天区变宽
    resize_main_window(&window, delta, PanelSide::Right, min_width)
}

// ---------------------------------------------------------------------------
// 面板停靠：窗口外扩的记账与几何
// ---------------------------------------------------------------------------

/// 面板停靠状态切换：常驻时把主窗口往**该侧**外扩 `width` 逻辑像素
/// （**等于侧边栏实际宽度**，旧版写死 300，于是拖宽侧边栏后差额会挤掉聊天区）。
///
/// 记账按侧分开（`PanelSides`）：收起时要知道"这一侧当初扩了多少、往哪边扩的"，
/// 才能原样退回——只记一个布尔值撑不住两侧同时常驻。
#[tauri::command]
pub fn set_panel_docked(
    window: tauri::Window,
    state: State<'_, AppState>,
    side: String,
    docked: bool,
    width: f64,
    // **窗口总宽下限**（= 聊天区最小宽度 + 所有常驻面板宽度）。
    // 由前端算好传进来 —— 拖动面板宽度后后端的记账会落后一步，只有前端知道两侧当前的真实宽度。
    min_width: f64,
) -> Result<(), String> {
    let s = PanelSide::parse(&side);
    // 宽度**不在这里**夹 [240,440]：上下限按面板不同（左侧 240–440、右侧 440–600），
    // 只有前端外壳的 clampW 知道每个面板的 min/max，故归它管（见 Sidebar.tsx 的
    // minPanelWidth / maxPanelWidth）。这里只留一个防呆区间，挡住异常值。
    // 否则：右面板拖到 500 而这里记成 440，外扩与最小宽度都会少算 60。
    let w = width.clamp(120.0, 1200.0);

    let mut guard = state.panel.lock().unwrap_or_else(|e| e.into_inner());
    let prev = guard.get(s);

    // 幂等：目标外扩量没变 → 什么都不做（重复调用不能叠加外扩）
    let target = if docked { w } else { 0.0 };
    if (target - prev.map(|p| p.width).unwrap_or(f64::NAN)).abs() < 0.5 {
        return Ok(())
    }

    // 首次停靠才判断生长方向；之后沿用（不重新判断，避免来回换边抖动）
    let grew_left = match prev {
        Some(p) => p.grew_left,
        None => s == PanelSide::Left && can_grow_left(&window, w),
    };

    let min_w = min_width.max(360.0);

    let delta = target - prev.map(|p| p.width).unwrap_or(0.0);
    if delta.abs() >= 0.5 {
        resize_main_window(&window, delta, s, min_w)?;
    }
    guard.set(s, if docked { Some(PanelExpand { width: w, grew_left }) } else { None });
    Ok(())
}

/// 减轻拖动窗口边缘 resize 时的闪烁（仅 Windows 有效，其它平台是空实现）。
///
/// 拖动窗口边缘缩放时，WebView2 的 bounds 更新滞后于窗口 bounds 一两帧，
/// 这期间新露出的区域显示的是**窗口背景色**（默认白/黑），看起来就是"黑白边"。
/// 把它设成 UI 的背景色（与 `styles.css` 的 `--bg` 一致），视觉上就几乎看不出来了。
///
/// 这不是代码 bug：原生窗口的 `WM_PAINT` 在同一帧完成，WebView 是独立合成器，
/// 天然滞后——是 WebView 类应用的通病。
///
/// > 另一半现象（贴右/贴底元素"偏移后归位"）**没有解决**，试过 `WS_EX_COMPOSITED`
/// > 与 `SWP_NOCOPYBITS` 均无效，实测记录见 `docs/窗口resize闪烁排查.md`。
#[cfg(windows)]
pub fn apply_resize_flicker_fixes(win: &tauri::WebviewWindow) {
    // 与 styles.css 的 `--bg` 保持一致（#0f1117）
    let _ = win.set_background_color(Some(tauri::window::Color(0x0f, 0x11, 0x17, 255)));
}

#[cfg(not(windows))]
pub fn apply_resize_flicker_fixes(_win: &tauri::WebviewWindow) {}

/// 设置窗口最小宽度（高度恒为 400）。
///
/// 抽成独立命令是因为它不止"开关常驻"时会变：**拖动面板宽度**改了宽度后，
/// 下限也要跟着抬，否则面板拉宽后聊天区又能被缩到没法用。
#[tauri::command]
pub fn set_window_min_width(window: tauri::Window, min_width: f64) -> Result<(), String> {
    window
        .set_min_size(Some(tauri::Size::Logical(tauri::LogicalSize::new(
            min_width.max(360.0),
            400.0,
        ))))
        .map_err(|e| e.to_string())
}

/// 窗口置顶：开启后始终在最前，且失焦也不隐藏（配合前端标题栏的"置顶"按钮）。
#[tauri::command]
pub fn set_always_on_top(window: tauri::Window, on: bool) -> Result<(), String> {
    window.set_always_on_top(on).map_err(|e| e.to_string())
}

/// 原生对话框（文件选择等）打开/关闭时由前端通知：打开期间窗口失焦是预期的，
/// 不要让"失焦自动隐藏"把配置面板藏到托盘后面。
#[tauri::command]
pub fn set_dialog_open(state: State<'_, AppState>, open: bool) {
    *state.dialog_open.lock().unwrap_or_else(|e| e.into_inner()) = open;
}

/// 左边还有没有空间容纳 `width`：没有就回落向右扩。
///
/// 目前只按"左缘不小于 0"判断，没读 monitor 可用区（那需要
/// `core:window:allow-current-monitor` 权限）。多显示器且副屏在主屏左侧时可能误判——
/// 但**判断不了就右扩**是安全降级，最坏只是退回旧行为。
fn can_grow_left(window: &tauri::Window, width: f64) -> bool {
    let scale = window.scale_factor().unwrap_or(1.0);
    let Ok(pos) = window.outer_position() else {
        return false;
    };
    pos.x as f64 - width * scale >= 0.0
}

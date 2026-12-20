use crate::config;
use crate::config::ProviderConfig;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

/// 插件清单：plugins/<id>/plugin.json
///
/// 设计原则：插件对外暴露 OpenAI 兼容接口，核心眼里它跟任何云端服务没区别，
/// 只是 base_url 是本机端口。核心不含任何推理逻辑，插件目录不存在就等于不存在。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginManifest {
    pub id: String,
    pub name: String,
    /// 提供的能力，取值对应能力槽：chat / vision / image / video / embedding
    #[serde(default)]
    pub provides: Vec<String>,
    #[serde(default)]
    pub runtime: Option<PluginRuntime>,
    /// 是否启用；禁用后不出现在服务列表里。默认启用
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// 是否跟随程序启动。默认懒启动（用到才拉起）
    #[serde(default)]
    pub autostart: bool,
    /// 插件提供的工具（function calling）。核心据此把模型的 tool_call
    /// 路由到本插件 sidecar 的 /tools/{name}，不内置任何具体工具逻辑。
    #[serde(default)]
    pub tools: Vec<ToolDef>,
    /// 插件自己声明的设置面板 schema。主程序只按此通用渲染，不内置任何插件专属 UI；
    /// 删掉插件目录，主程序里就一行插件面板代码都不剩，符合「主程序只提供接口」原则。
    #[serde(default)]
    pub config_ui: Option<Vec<UiField>>,
}

/// 插件设置面板里一个字段的描述。主程序据此通用渲染，完全不认识具体插件。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiField {
    /// 配置键（对应 runtime 里的字段，如 command / port / searxng / model 等）
    pub key: String,
    /// 显示标签
    pub label: String,
    /// 控件类型：text / number / bool / file / lines
    #[serde(default = "default_field_type")]
    pub r#type: String,
    /// 占位符
    #[serde(default)]
    pub placeholder: String,
    /// 提示文字
    #[serde(default)]
    pub hint: String,
    /// 若设置，保存时会把该字段的值联动写入对应能力槽（如 "chat" / "vision"）。
    /// 这是数据驱动的能力联动，主程序不写任何插件专属分支。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability: Option<String>,
    /// 联动写入能力槽时，取哪个字段的值（默认取本字段）。
    /// 例如 mmproj 字段负责触发，但写入的是 model 字段的值。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_from: Option<String>,
    /// 下拉选项（type = "select" 时使用；值即显示文本）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
}

fn default_field_type() -> String {
    "text".to_string()
}

/// 插件对外声明的一个工具。核心只负责把它透传给模型、并在模型发起调用时
/// 把请求路由给声明该工具的插件 sidecar——工具的实现完全在插件侧。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDef {
    /// 工具名；模型在 tool_calls 里返回的 function.name
    pub name: String,
    /// 给模型看的工具说明
    pub description: String,
    /// 参数 JSON Schema；缺省视为空对象 {}
    #[serde(default)]
    pub parameters: serde_json::Value,
    /// 该工具的**运行参数**声明（超时/重试等），主程序据此通用渲染设置面板。
    /// 不声明也没关系——核心会兜底补上通用的超时字段（见 `lib.rs` 的 `core_tool_fields`）。
    #[serde(default)]
    pub config_ui: Option<Vec<UiField>>,
    /// 该工具会产出**供模型观看的图像**（§视觉注入）：结果 JSON 的 images 数组
    /// 里的本地图片会被核心转 base64 注入下一轮消息。
    #[serde(default)]
    pub vision_output: bool,
}

fn default_true() -> bool {
    true
}

/// 保存插件配置时传的补丁：任意键值对。主程序不认识具体字段，只透传写入插件 runtime。
/// 这样插件加什么配置项都不用改主程序，真正可拆换。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct PluginConfigPatch {
    #[serde(flatten)]
    pub fields: std::collections::HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginRuntime {
    /// 可执行文件（相对插件目录）。留空则必须在设置的「启动文件」里指定，
    /// 因为不存在“只拷一个 exe 就能跑”的情况——它依赖同目录的一堆 dll。
    #[serde(default)]
    pub command: String,
    /// 协议；目前只支持 openai-compatible
    #[serde(default)]
    pub protocol: String,
    /// sidecar 监听端口
    pub port: u16,
    /// 启动参数；{model} 会被替换为实际模型路径，{port} 替换为端口
    #[serde(default)]
    pub args: Vec<String>,
    /// 插件自定义配置项（键值对）。核心完全不认识任何具体键名：
    /// args 里的 `{key}` 会被替换成对应值；args 里没出现的、且值非空的，
    /// 会以 `--key value` 形式补传给 sidecar。
    /// 插件想传什么配置都行（视觉投影、后端地址……），核心不做任何假设。
    #[serde(default)]
    pub config: std::collections::HashMap<String, String>,
}

#[derive(Debug, Clone)]
pub struct Plugin {
    pub manifest: PluginManifest,
    pub dir: PathBuf,
}

#[cfg(windows)]
/// 取某个 PID 的映像名（tasklist，几十毫秒）。取不到返回 None。
fn process_image(pid: &str) -> Option<String> {
    let out = Command::new("tasklist")
        .args(["/FI", &format!("PID eq {}", pid), "/FO", "CSV", "/NH"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let first = text.lines().next()?.trim();
    // 没匹配到时 tasklist 会输出「信息: 没有运行的任务匹配指定标准。」
    if first.is_empty() || first.starts_with("信息:") || first.starts_with("INFO:") {
        return None;
    }
    let name = first.split(',').next()?.trim().trim_matches('"').to_string();
    if name.is_empty() {
        None
    } else {
        Some(name)
    }
}

#[cfg(windows)]
/// 取某个 PID 的完整命令行（PowerShell/CIM，约 1 秒）。
/// **只在粗筛命中后才调用** —— 平时没必要付这个启动开销。
fn process_cmdline(pid: &str) -> Option<String> {
    let out = Command::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &format!(
                "(Get-CimInstance Win32_Process -Filter \"ProcessId={}\").CommandLine",
                pid
            ),
        ])
        .output()
        .ok()?;
    let t = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if t.is_empty() {
        None
    } else {
        Some(t)
    }
}

#[cfg(windows)]
/// 这个 PID 是不是"我们的 sidecar 残留"。
///
/// ① **粗筛**：映像名与 sidecar 可执行文件同名（快）；
/// ② **细查**：命令行里含该 sidecar 路径、或它的所在目录 —— 用来区分
///    "两个插件用了同一个 exe 名（都在用 llama-server.exe）"。
///
/// 任一步认不出来就返回 false（= **不杀**）。宁可插件起不来并给出明确报错，
/// 也不能杀掉用户自己的进程。
fn is_our_sidecar(pid: &str, sidecar: &str) -> bool {
    let exe = std::path::Path::new(sidecar);
    let exe_name = exe
        .file_name()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if exe_name.is_empty() {
        return false;
    }
    let Some(img) = process_image(pid) else {
        return false;
    };
    let img_name = std::path::Path::new(&img)
        .file_name()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if img_name != exe_name {
        return false;
    }
    // 粗筛过了，才值得付 PowerShell 那 1 秒
    let Some(cmd) = process_cmdline(pid) else {
        return false;
    };
    let cmd = cmd.to_lowercase().replace('/', "\\");
    let full = sidecar.to_lowercase().replace('/', "\\");
    let dir = exe
        .parent()
        .map(|p| p.to_string_lossy().to_lowercase().replace('/', "\\"))
        .unwrap_or_default();
    (!dir.is_empty() && cmd.contains(&dir)) || cmd.contains(&full)
}

/// 干掉占用某个端口的进程。用于清理“不是本会话拉起”的残留 sidecar
/// （比如上次 app 被强杀，sidecar 进程还活着）。
///
/// **强杀前先验明身份**：`sidecar` = 该插件 sidecar 的可执行文件路径。
/// 端口被占用 ≠ 占着它的一定是我们的残留，也可能是用户自己起的另一个服务 ——
/// 认不出来就**不杀**，只打日志让用户手动处理。
fn kill_listening(port: u16, sidecar: &str) -> bool {
    #[cfg(windows)]
    {
        if sidecar.trim().is_empty() {
            eprintln!(
                "[quickai] 端口 {} 被占用，但拿不到该插件的启动文件路径，已跳过清理（不冒险强杀）",
                port
            );
            return false;
        }
        let out = Command::new("netstat").args(["-ano", "-p", "TCP"]).output();
        let Ok(out) = out else {
            return false
        };
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        let targets = [
            format!("127.0.0.1:{}", port),
            format!("0.0.0.0:{}", port),
            format!("[::]:{}", port),
            format!("[::1]:{}", port),
        ];
        let mut killed = false;
        for line in text.lines() {
            if !line.contains("LISTENING") {
                continue
            }
            if !targets.iter().any(|t| line.contains(t)) {
                continue
            }
            if let Some(pid) = line.split_whitespace().last() {
                if pid.parse::<u32>().map(|n| n > 0).unwrap_or(false) {
                    if !is_our_sidecar(pid, sidecar) {
                        eprintln!(
                            "[quickai] 端口 {} 被进程 {} 占用，但它不是本插件的 sidecar（{}）——已跳过，未强杀。若确认是残留，请手动结束该进程",
                            port,
                            pid,
                            sidecar
                        );
                        continue;
                    }
                    let _ = Command::new("taskkill").args(["/F", "/PID", pid]).output();
                    killed = true;
                }
            }
        }
        killed
    }
    #[cfg(not(windows))]
    {
        let _ = (port, sidecar);
        false
    }
}

/// 插件运行态，给设置页显示用
#[derive(Debug, Clone, Serialize)]
pub struct PluginStatus {
    pub id: String,
    pub name: String,
    pub provider_id: String,
    /// 进程是否已拉起
    pub running: bool,
    /// 端口是否已能连上（模型加载完、可以服务了才算 ready）
    pub ready: bool,
    pub port: u16,
    pub models: Vec<String>,
    /// 实际会启动的可执行文件路径
    pub command: String,
    /// 插件声明的设置面板 schema（主程序据此通用渲染）
    pub config_ui: Vec<UiField>,
    /// 各配置项当前值（key → value），供编辑面板回显；主程序不关心具体键含义
    pub config: std::collections::HashMap<String, serde_json::Value>,
    /// 插件声明的工具（function calling）。设置页「工具」模块据此展示可开关的工具列表。
    pub tools: Vec<ToolDef>,
}

/// 记录某插件“实际拉起时”的运行参数，用来判断保存后是否需要重启。
/// 换模型 / 换配置 / 换端口都必须重启进程，所以这些项任一变化就重启。
#[derive(Debug, Clone, PartialEq)]
struct LaunchKey {
    model: String,
    /// 自定义配置项快照（键名由插件自己定，核心不关心）
    config: std::collections::HashMap<String, String>,
    port: u16,
    command: String,
    args: Vec<String>,
}

/// 插件宿主：发现 + 按需拉起（懒启动）+ 退出收干净
pub struct PluginHost {
    pub plugins: Vec<Plugin>,
    children: HashMap<String, Child>,
    /// 与 children 同步：记录每个在跑插件的启动参数快照
    launched: HashMap<String, LaunchKey>,
}

impl PluginHost {
    const LOG_NAME: &'static str = "sidecar.log";

    pub fn new(plugins: Vec<Plugin>) -> Self {
        Self {
            plugins,
            children: HashMap::new(),
            launched: HashMap::new(),
        }
    }

    pub fn find_by_provider_id(&self, provider_id: &str) -> Option<&Plugin> {
        let pid = provider_id.strip_prefix("plugin:")?;
        self.plugins.iter().find(|p| p.manifest.id == pid)
    }

    /// 该插件是否真的需要模型：只有它自己的启动参数里用了 {model} 占位符才需要。
    /// 工具型插件（例如联网搜索）不需要模型，启动时不该被要求去「能力分配」里配模型。
    pub fn requires_model(&self, provider_id: &str) -> bool {
        match self.find_by_provider_id(provider_id) {
            Some(p) => p
                .manifest
                .runtime
                .as_ref()
                .map(|rt| rt.args.iter().any(|a| a.contains("{model}")))
                .unwrap_or(false),
            None => false,
        }
    }

    /// 重新扫描插件目录：新增/删掉插件不用重启 app。
    /// 目录已被删掉的插件，其进程也会被收掉。
    pub fn rescan(&mut self) {
        let found = scan(&plugins_root());
        let alive: std::collections::HashSet<String> =
            found.iter().map(|p| p.manifest.id.clone()).collect();
        let gone: Vec<String> = self
            .children
            .keys()
            .filter(|k| !alive.contains(*k))
            .cloned()
            .collect();
        for k in gone {
            if let Some(mut c) = self.children.remove(&k) {
                let _ = c.kill();
                let _ = c.wait();
            }
            self.launched.remove(&k);
        }
        self.plugins = found;
    }

    /// 停掉某个插件：先杀自己拉起的进程；只有端口仍被占用时才做反查清理
    /// （netstat 会枚举全部连接，较慢，能不跑就不跑）
    pub fn stop(&mut self, provider_id: &str) -> bool {
        let Some(pid) = provider_id.strip_prefix("plugin:") else {
            return false
        };
        let mut did = false;
        if let Some(mut c) = self.children.remove(pid) {
            let _ = c.kill();
            let _ = c.wait();
            did = true;
        }
        self.launched.remove(pid);
        if let Some(p) = self.plugins.iter().find(|x| x.manifest.id == pid) {
            if let Some(rt) = &p.manifest.runtime {
                // 端口还连得上＝有进程占着（比如上次没退干净的残留），这时才反查
                if std::net::TcpStream::connect(("127.0.0.1", rt.port)).is_ok() {
                    if kill_listening(rt.port, &self.sidecar_path(provider_id)) {
                        did = true
                    }
                }
            }
        }
        did
    }

    /// 把 APP 配置里保存的插件配置值（用户在设置面板填的）合并进内存 runtime。
    /// plugin.json 提供插件自带的默认值，APP 配置里的值优先覆盖它。
    /// 「插件归插件、配置归配置」：插件目录只读，用户配置跟着 config.json 走。
    pub fn apply_cfg(&mut self, all: &std::collections::HashMap<String, crate::config::PluginCfg>) {
        for p in self.plugins.iter_mut() {
            let Some(pc) = all.get(&p.manifest.id) else {
                continue
            };
            if let Some(cmd) = &pc.command {
                if let Some(rt) = p.manifest.runtime.as_mut() {
                    rt.command = cmd.clone();
                }
            }
            if let Some(port) = pc.port {
                if let Some(rt) = p.manifest.runtime.as_mut() {
                    rt.port = port;
                }
            }
            if let Some(args) = &pc.args {
                if let Some(rt) = p.manifest.runtime.as_mut() {
                    rt.args = args.clone();
                }
            }
            if let Some(a) = pc.autostart {
                p.manifest.autostart = a;
            }
            if let Some(e) = pc.enabled {
                p.manifest.enabled = e;
            }
            if let Some(rt) = p.manifest.runtime.as_mut() {
                for (k, v) in &pc.config {
                    rt.config.insert(k.clone(), v.clone());
                }
            }
        }
    }

    /// 把设置面板提交的值应用到插件运行态（仅内存）：更新 runtime / autostart / enabled，
    /// 运行中且启动参数变了则按差异重启。
    /// 这里**不落盘**：配置值属于 APP 的用户配置，由 save_plugin_config 存进 config.json；
    /// plugin.json 只保留插件自带的默认值，插件目录全程只读。
    pub fn save_manifest(
        &mut self,
        provider_id: &str,
        patch: PluginConfigPatch,
    ) -> Result<(), String> {
        let Some(pid) = provider_id.strip_prefix("plugin:") else {
            return Err("不是插件 provider".to_string())
        };
        // 先取出目录，避免借用冲突（同时确认插件存在）
        let _dir = match self.plugins.iter().find(|x| x.manifest.id == pid) {
            Some(p) => p.dir.clone(),
            None => return Err("找不到这个插件".to_string()),
        };

        let mut rt = self
            .plugins
            .iter()
            .find(|x| x.manifest.id == pid)
            .and_then(|p| p.manifest.runtime.clone())
            .ok_or_else(|| "插件没有声明 runtime".to_string())?;

        let f = &patch.fields;
        if let Some(v) = f.get("command").and_then(|x| x.as_str()) {
            rt.command = v.to_string();
        }
        if let Some(v) = f.get("port").and_then(|x| x.as_u64()) {
            rt.port = v as u16;
        }
        if let Some(v) = f.get("args").and_then(|x| x.as_array()) {
            rt.args = v
                .iter()
                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                .collect();
        }
        // 其余键值对（不论插件叫它 mmproj、searxng 还是别的什么）统一进 runtime.config。
        // 核心不认识任何具体键名，插件加新配置项不用改核心。
        // model 不落盘：它是运行时参数，不写进 plugin.json。
        const RESERVED: [&str; 6] = ["command", "port", "args", "model", "autostart", "enabled"];
        for (k, v) in f.iter() {
            if RESERVED.contains(&k.as_str()) {
                continue;
            }
            let s = match v {
                serde_json::Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            rt.config.insert(k.clone(), s);
        }

        // 能力（provides）完全由插件自己在 manifest 里声明，核心不再替任何插件算。
        // 本地 LLM / 联网搜索 / 未来新插件一视同仁，主程序零插件专属逻辑。

        // 用新值更新内存里的清单
        for p in self.plugins.iter_mut() {
            if p.manifest.id == pid {
                p.manifest.runtime = Some(rt.clone());
                if let Some(v) = f.get("autostart").and_then(|x| x.as_bool()) {
                    p.manifest.autostart = v;
                }
                if let Some(v) = f.get("enabled").and_then(|x| x.as_bool()) {
                    p.manifest.enabled = v;
                }
            }
        }

        // 若正在运行且运行参数变了，按差异重启（换模型 / 换配置必须重启进程）
        // 注意要放在“内容未变直接返回”之前：model 不写进 plugin.json，
        // 光看文件内容比不出变化，但模型确实变了，必须重启。
        let new_key = LaunchKey {
            // model 不写进 plugin.json：若本次保存的 patch 没带 model（绝大多数工具型插件的
            // config_ui 不暴露 model 字段），就以"当前已拉起实例的 model"为基准比对，
            // 避免 new_key.model 默认成空串、与 lazy-start 时实际传入的 model 不一致，
            // 导致每次点保存都误判"参数变了"而去重启插件（重载模型 / 重拉 SearXNG 很卡）。
            // 只有当 config_ui 真的暴露 model 字段（本地 LLM）时，才用 patch 里的 model 比对。
            model: f
                .get("model")
                .and_then(|x| x.as_str())
                .map(|s| s.to_string())
                .or_else(|| self.launched.get(pid).map(|k| k.model.clone()))
                .unwrap_or_default(),
            config: rt.config.clone(),
            port: rt.port,
            command: rt.command.clone(),
            args: rt.args.clone(),
        };
        let prov_id = provider_id_of(pid);
        if self.children.contains_key(pid) {
            let changed = self.launched.get(pid).map(|k| *k != new_key).unwrap_or(true);
            if changed {
                if new_key.model.trim().is_empty() {
                    // 模型被清空：无法加载，直接停掉
                    self.stop(&prov_id);
                } else {
                    self.stop(&prov_id);
                    // 等端口真正释放，避免新进程因端口被占改用默认端口导致超时
                    for _ in 0..50 {
                        if std::net::TcpStream::connect(("127.0.0.1", new_key.port)).is_err() {
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(100));
                    }
                    if let Err(e) = self.spawn_if_needed(&prov_id, &new_key.model) {
                        return Err(format!("重启插件失败：{}", e));
                    }
                }
            }
        }

        // 配置值不再写进插件目录：它属于 APP 的用户配置（设置面板内容），与 API 服务同级，
        // 统一存 config.json，由 save_plugin_config 走 config::save（未变不写 → 秒存）。
        // 插件目录在整个保存过程里只读：插件自带的默认值永远留在 plugin.json，
        // 用户配的值进 APP 配置，插件删除/替换都不会带走用户配置。
        Ok(())
    }

    /// 若 provider 是插件且尚未运行，就拉起它的 sidecar（懒启动）。
    /// 返回需要等待就绪的端口；None＝无需等待（不是插件，或已在运行）。
    pub fn spawn_if_needed(
        &mut self,
        provider_id: &str,
        model: &str,
    ) -> Result<Option<u16>, String> {
        let p = match self.find_by_provider_id(provider_id) {
            Some(p) => p.clone(),
            None => return Ok(None),
        };
        if !p.manifest.enabled {
            return Err(format!("插件 {} 已被禁用", p.manifest.name))
        }
        // 记录里已有进程：先确认它还活着。sidecar 可能已崩溃退出
        // （例如端口被上次残留进程占用，绑定失败直接退出），这时必须清掉记录重新拉起，
        // 否则核心会一直以为它在跑，永远不再启动，工具调用全部失败。
        let dead = match self.children.get_mut(&p.manifest.id) {
            Some(c) => matches!(c.try_wait(), Ok(Some(_))),
            None => false,
        };
        if dead {
            if let Some(mut c) = self.children.remove(&p.manifest.id) {
                let _ = c.wait();
            }
            self.launched.remove(&p.manifest.id);
        } else if self.children.contains_key(&p.manifest.id) {
            return Ok(None)
        }

        let rt = p
            .manifest
            .runtime
            .clone()
            .ok_or_else(|| format!("插件 {} 没有声明 runtime", p.manifest.name))?;

        // 端口被“非本会话”的残留进程占着（比如上次 app 被强杀、sidecar 没跟着退）：
        // 启动前先回收，否则新 sidecar 绑定会失败直接退出，工具永远调不通。
        if rt.port != 0 && std::net::TcpStream::connect(("127.0.0.1", rt.port)).is_ok() {
            kill_listening(rt.port, &self.sidecar_path(provider_id));
            for _ in 0..50 {
                if std::net::TcpStream::connect(("127.0.0.1", rt.port)).is_err() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        }

        if !rt.protocol.is_empty() && rt.protocol != "openai-compatible" {
            return Err(format!(
                "插件 {} 的协议 {} 暂不支持",
                p.manifest.name, rt.protocol
            ))
        }

        // 并非所有插件都需要模型（例如纯工具型插件）。
        // 仅当 runtime.args 用到 {model} 占位符时才去解析模型路径，
        // 否则允许 model 为空，避免工具型插件被强制要求配置聊天模型。
        let needs_model = rt.args.iter().any(|a| a.contains("{model}"));
        let model_path = if needs_model {
            resolve_model(&p, model)?
        } else {
            String::new()
        };
        let port_str = rt.port.to_string();

        // 自定义配置项：算出每个键实际要传给 sidecar 的值。
        // 声明为 file 的按文件路径解析（相对插件目录 / models 目录），其余原样透传
        // （比如后端地址 URL 不能当路径解析）。核心不认识任何具体键名。
        let mut cfg_vals: std::collections::HashMap<String, String> =
            std::collections::HashMap::new();
        for (k, v) in &rt.config {
            if v.trim().is_empty() {
                cfg_vals.insert(k.clone(), String::new());
                continue;
            }
            let is_file = p
                .manifest
                .config_ui
                .as_ref()
                .map(|ui| ui.iter().any(|f| f.key == *k && f.r#type == "file"))
                .unwrap_or(false);
            cfg_vals.insert(
                k.clone(),
                if is_file {
                    resolve_config_file(&p, v)?
                } else {
                    v.clone()
                },
            );
        }
        // HashMap 迭代顺序不定，排序保证每次生成的启动参数一致
        let mut cfg_keys: Vec<&String> = cfg_vals.keys().collect();
        cfg_keys.sort();

        // 清单里声明的端口必须真正生效，否则 sidecar 会用它自己的默认端口，
        // 核心却一直等清单端口 —— 结果就是每次都干等到超时。
        let base: Vec<String> = rt.args.clone();
        let has_port = base.iter().any(|a| {
            let t = a.trim();
            t == "--port" || t == "-p" || t.starts_with("--port=") || t.contains("{port}")
        });

        let mut args: Vec<String> = base
            .iter()
            .map(|a| {
                let mut s = a.replace("{model}", &model_path).replace("{port}", &port_str);
                for k in &cfg_keys {
                    s = s.replace(&format!("{{{}}}", k), &cfg_vals[*k]);
                }
                s
            })
            .collect();

        if !has_port {
            args.push("--port".to_string());
            args.push(port_str);
        }

        // 自定义配置项：args 里没带 --key 且配了值时，补上 `--key value`
        for k in &cfg_keys {
            let v = &cfg_vals[*k];
            if v.trim().is_empty() {
                continue;
            }
            let has_key = base.iter().any(|a| {
                let t = a.trim();
                t == format!("--{}", k)
                    || t.starts_with(&format!("--{}=", k))
                    || t.contains(&format!("{{{}}}", k))
            });
            if !has_key {
                args.push(format!("--{}", k));
                args.push(v.trim().to_string());
            }
        }

        let exe = self.effective_command(provider_id).ok_or_else(|| {
            format!(
                "插件 {} 还没指定启动文件：在「设置 → 服务配置」里编辑它，用「选择文件」指定它的启动文件。",
                p.manifest.name
            )
        })?;
        if !exe.exists() {
            return Err(format!(
                "插件 {} 的启动文件不存在：{}\n到「设置 → 服务配置」里重新选择。",
                p.manifest.name,
                exe.display()
            ))
        }
        // 工作目录放到 exe 所在目录，保证它能找到自己依赖的 dll
        let cwd = exe
            .parent()
            .map(|d| d.to_path_buf())
            .unwrap_or_else(|| p.dir.clone());

        // sidecar 的输出写进插件目录下的 sidecar.log，方便排查“起了但没起来”
        let mut cmd = Command::new(&exe);
        cmd.current_dir(&cwd).args(&args);
        if let Ok(f) = File::create(p.dir.join(Self::LOG_NAME)) {
            if let Ok(f2) = f.try_clone() {
                cmd.stdout(Stdio::from(f)).stderr(Stdio::from(f2));
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // CREATE_NO_WINDOW：sidecar 不弹控制台窗口
            cmd.creation_flags(0x0800_0000);
        }

        let child = cmd.spawn().map_err(|e| {
            format!(
                "启动插件 {} 失败（{}）：{}\n确认 exe 已放进插件目录",
                p.manifest.name,
                exe.display(),
                e
            )
        })?;

        self.children.insert(p.manifest.id.clone(), child);
        self.launched.insert(
            p.manifest.id.clone(),
            LaunchKey {
                model: model.to_string(),
                config: rt.config.clone(),
                port: rt.port,
                command: rt.command.clone(),
                args: rt.args.clone(),
            },
        );
        Ok(Some(rt.port))
    }

    /// 该插件 sidecar 的可执行文件路径（字符串形式），拿不到返回空串。
    ///
    /// 用途只有一个：**强杀前的身份校验**（见 `kill_listening`）。空串表示"无从判断"，
    /// 此时 `kill_listening` 会选择不杀。
    pub fn sidecar_path(&self, provider_id: &str) -> String {
        self.effective_command(provider_id)
            .map(|x| x.to_string_lossy().to_string())
            .unwrap_or_default()
    }

    /// 实际使用的 exe 路径：绝对路径或相对插件目录。
    /// 清单里留空则返回 None —— 插件必须先指定启动文件才能用。
    pub fn effective_command(&self, provider_id: &str) -> Option<PathBuf> {
        let p = self.find_by_provider_id(provider_id)?;
        let fallback = p
            .manifest
            .runtime
            .as_ref()
            .map(|r| r.command.as_str())
            .unwrap_or("");
        let c = fallback.trim();
        if c.is_empty() {
            return None
        }
        Some(if Path::new(c).is_absolute() {
            PathBuf::from(c)
        } else {
            p.dir.join(c)
        })
    }

    /// 插件进程是否已退出。None＝不是插件进程 / 没在跑
    pub fn exited(&mut self, provider_id: &str) -> Option<bool> {
        let id = provider_id.strip_prefix("plugin:")?.to_string();
        let child = self.children.get_mut(&id)?;
        match child.try_wait() {
            Ok(Some(_)) => Some(true),
            Ok(None) => Some(false),
            Err(_) => Some(true),
        }
    }

    /// 读取 sidecar 的完整日志（给日志窗口用）
    pub fn full_log(&self, provider_id: &str) -> Option<String> {
        let p = self.find_by_provider_id(provider_id)?;
        std::fs::read_to_string(p.dir.join(Self::LOG_NAME)).ok()
    }

    /// 读取 sidecar 日志的最后若干行
    pub fn log_tail(&self, provider_id: &str, max_lines: usize) -> Option<String> {
        let p = self.find_by_provider_id(provider_id)?;
        let s = std::fs::read_to_string(p.dir.join(Self::LOG_NAME)).ok()?;
        let lines: Vec<&str> = s.lines().collect();
        let start = lines.len().saturating_sub(max_lines);
        Some(lines[start..].join("\n"))
    }

    /// 当前各插件的运行状态
    pub fn status(&self) -> Vec<PluginStatus> {
        self.plugins
            .iter()
            .filter_map(|p| {
                let prov = provider_id_of(&p.manifest.id);
                let rt = p.manifest.runtime.as_ref()?;
                let port = rt.port;
                let mut config = std::collections::HashMap::new();
                config.insert("command".to_string(), serde_json::json!(rt.command));
                config.insert("port".to_string(), serde_json::json!(rt.port));
                config.insert("args".to_string(), serde_json::json!(rt.args));
                for (k, v) in &rt.config {
                    config.insert(k.clone(), serde_json::json!(v));
                }
                config.insert("autostart".to_string(), serde_json::json!(p.manifest.autostart));
                config.insert("enabled".to_string(), serde_json::json!(p.manifest.enabled));
                Some(PluginStatus {
                    id: p.manifest.id.clone(),
                    name: p.manifest.name.clone(),
                    provider_id: provider_id_of(&p.manifest.id),
                    running: self.children.contains_key(&p.manifest.id),
                    // ready 只在"我们自己拉起了进程"时才可能为真：没拉起就别去连端口。
                    // 原因：Windows 上连接一个没人监听的端口，包可能被防火墙直接丢弃，
                    // connect 要等系统 TCP 超时才返回（实测约 4 秒）——插件未启动时每次
                    // 取状态都白等 4 秒，这就是「没启动点保存也卡几秒」的根因。
                    // 即使真要探活也用 connect_timeout 设上限，绝不无限等。
                    ready: self.children.contains_key(&p.manifest.id)
                        && std::net::TcpStream::connect_timeout(
                            &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
                            std::time::Duration::from_millis(300),
                        )
                        .is_ok(),
                    port,
                    models: models_of(p),
                    command: self
                        .effective_command(&prov)
                        .map(|x| x.to_string_lossy().to_string())
                        .unwrap_or_default(),
                    config_ui: p.manifest.config_ui.clone().unwrap_or_default(),
                    config,
                    tools: p.manifest.tools.clone(),
                })
            })
            .collect()
    }

    pub fn stop_all(&mut self) {
        for (_, mut c) in self.children.drain() {
            let _ = c.kill();
            let _ = c.wait();
        }
        self.launched.clear();
    }

    /// 启动前回收“非本会话”残留 sidecar 占用的端口：上次 app 被强杀/崩溃，
    /// sidecar 没跟着退，端口还被占着。扫描所有插件端口，能连上就反查杀掉。
    /// 在 setup 阶段、任何插件被拉起之前调用，保证 app 一开端口就是干净的。
    pub fn cleanup_orphans(&self) {
        for p in &self.plugins {
            let Some(rt) = &p.manifest.runtime else {
                continue
            };
            if rt.port == 0 {
                continue
            }
            // 能连上＝有进程占着（多半是上次没退干净的残留），反查杀掉
            if std::net::TcpStream::connect(("127.0.0.1", rt.port)).is_ok() {
                kill_listening(rt.port, &self.sidecar_path(&provider_id_of(&p.manifest.id)));
            }
        }
    }
}

/// 把模型名解析成实际文件路径（支持绝对路径，或插件目录下 models/ 里的名字）
fn resolve_model(p: &Plugin, model: &str) -> Result<String, String> {
    if model.trim().is_empty() {
        return Err(format!(
            "插件 {} 需要指定一个模型",
            p.manifest.name
        ))
    }

    let as_path = PathBuf::from(model);
    if as_path.is_absolute() && as_path.exists() {
        return Ok(as_path.to_string_lossy().to_string())
    }

    let models_dir = p.dir.join("models");
    let direct = models_dir.join(model);
    if direct.exists() {
        return Ok(direct.to_string_lossy().to_string())
    }

    // 容错：目录下找同名前缀（可带/不带扩展名）
    if let Ok(rd) = std::fs::read_dir(&models_dir) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if name == model || name.starts_with(model) {
                return Ok(e.path().to_string_lossy().to_string())
            }
        }
    }

    Err(format!(
        "插件 {} 找不到模型：{}\n把模型文件放进 {}",
        p.manifest.name,
        model,
        models_dir.display()
    ))
}

/// 把某个「文件型配置项」解析成实际文件路径（支持绝对路径，或插件目录下 models/、插件根目录）。
/// 通用实现：核心不知道这是视觉投影还是别的什么文件，只按插件声明的 type=file 处理。
fn resolve_config_file(p: &Plugin, name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err(format!("插件 {} 有个文件型配置项的值为空", p.manifest.name))
    }
    let as_path = PathBuf::from(name);
    if as_path.is_absolute() && as_path.exists() {
        return Ok(as_path.to_string_lossy().to_string())
    }
    // 优先 models/ 目录（和模型放一起），其次插件根目录
    for dir in [p.dir.join("models"), p.dir.clone()] {
        let cand = dir.join(name);
        if cand.exists() {
            return Ok(cand.to_string_lossy().to_string())
        }
    }
    Err(format!(
        "插件 {} 找不到这个文件：{}\n把它放进 {} 或插件根目录",
        p.manifest.name,
        name,
        p.dir.join("models").display()
    ))
}

/// 扫描插件目录（exe 同级下的 plugins\）
pub fn scan(root: &Path) -> Vec<Plugin> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(root) else {
        return out
    };
    for e in rd.flatten() {
        let Ok(ft) = e.file_type() else { continue };
        if !ft.is_dir() {
            continue
        }
        let dir = e.path();
        if let Ok(s) = std::fs::read_to_string(dir.join("plugin.json")) {
            if let Ok(m) = serde_json::from_str::<PluginManifest>(&s) {
                // `provides` / `config_ui[].capability` 写错（拼写、大小写、沿用旧名）
                // 不会有任何报错，只会让插件在能力分配里**静默选不到**。这里自检并警告。
                // 只警告不丢弃、也不禁用插件：将来核心新增能力槽时，老 exe 遇到声明了
                // 新能力的插件仍能加载，不会把它判死。
                let declared = m
                    .provides
                    .iter()
                    .chain(m.config_ui.iter().flatten().filter_map(|f| f.capability.as_ref()));
                for c in declared {
                    if !config::is_cap_key(c) {
                        eprintln!(
                            "[quickai] 插件 {} 声明了未知能力 \"{}\"（已知：{}）——它不会出现在任何能力槽里",
                            m.id,
                            c,
                            config::CAP_KEYS.join(" / ")
                        );
                    }
                }
                out.push(Plugin { manifest: m, dir });
            }
        }
    }
    out
}

/// 插件配置文件路径（§19）：`<插件目录>/config.json`——跟插件走，
/// 取代 2026-10-13 起存主配置 config.json 的做法（方向修正）。
pub fn cfg_path(dir: &Path) -> PathBuf {
    dir.join("config.json")
}

/// 读插件目录里的用户配置；没有/解析失败 → 默认空（全部沿用出厂值）。
pub fn load_plugin_cfg(dir: &Path) -> crate::config::PluginCfg {
    std::fs::read_to_string(cfg_path(dir))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// 写插件目录里的用户配置。
pub fn save_plugin_cfg_file(dir: &Path, pc: &crate::config::PluginCfg) -> Result<(), String> {
    let body = serde_json::to_string_pretty(pc).map_err(|e| e.to_string())?;
    std::fs::write(cfg_path(dir), body).map_err(|e| format!("写插件配置失败：{}", e))
}

pub fn plugins_root() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("plugins")))
        .unwrap_or_else(|| PathBuf::from("plugins"))
}

/// 插件目录里可用的模型（models/ 下的文件名）。
/// 不做扩展名假设（.gguf 只是本地推理插件的一种），换任何格式的插件都不用改核心。
pub fn models_of(p: &Plugin) -> Vec<String> {
    let dir = p.dir.join("models");
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return vec![]
    };
    let mut v: Vec<String> = rd
        .flatten()
        .filter_map(|e| {
            let ft = e.file_type().ok()?;
            if ft.is_dir() {
                return None
            }
            Some(e.file_name().to_string_lossy().to_string())
        })
        .collect();
    v.sort();
    v
}

/// 插件 provider 的 id。**统一由这里生成**，别处不要再手拼 `format!("plugin:{}", id)`——
/// 那种手拼曾散落多处，格式一改就得全局搜着改，极易漏。
pub fn provider_id_of(plugin_id: &str) -> String {
    format!("plugin:{}", plugin_id)
}

/// 插件的 base_url。**统一由这里生成**（理由同 `provider_id_of`）。
pub fn base_url_of(port: u16) -> String {
    format!("http://127.0.0.1:{}/v1", port)
}

/// 插件对外声明的能力 = 清单 `provides` ∪ `config_ui` 里声明过的 `capability`。
///
/// **为什么要并上 `config_ui`**：插件可以靠字段的 `capability` 声明把自己挂进某个能力槽
/// （local-llm 的 `model`→chat、`mmproj`→vision 就是这么挂的），但那条路只写**能力槽**、
/// 不动 `provides`；而能力分配的下拉是按 `capabilities` 过滤的（`SettingsView::slotEditor`），
/// 于是会出现"槽里有它、下拉里却选不到"的矛盾。声明过 `capability` 就等于"具备该能力"，
/// 这里并上即可让两条路对账。
///
/// 未知取值**不丢弃**（原样保留，只由 `scan` 记警告）：将来核心新增能力槽时，
/// 旧 exe 遇到声明了新能力的插件也不会把它判死。
pub fn declared_caps(m: &PluginManifest) -> Vec<String> {
    let mut caps: Vec<String> = m.provides.clone();
    for f in m.config_ui.iter().flatten() {
        if let Some(c) = &f.capability {
            if config::is_cap_key(c) && !caps.iter().any(|x| x == c) {
                caps.push(c.clone());
            }
        }
    }
    caps
}

/// 插件对外就是一个普通 provider，只是地址指向本机端口。被禁用的不会出现。
pub fn providers_of(list: &[Plugin]) -> Vec<ProviderConfig> {
    list.iter()
        .filter(|p| p.manifest.enabled)
        .filter_map(|p| {
            let prov = provider_id_of(&p.manifest.id);
            let port = p.manifest.runtime.as_ref()?.port;
            Some(ProviderConfig {
                id: prov,
                name: format!("{}（插件）", p.manifest.name),
                base_url: base_url_of(port),
                api_key: String::new(),
                capabilities: declared_caps(&p.manifest),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(provides: &[&str], ui_caps: &[&str]) -> PluginManifest {
        PluginManifest {
            id: "t".to_string(),
            name: "测试插件".to_string(),
            provides: provides.iter().map(|s| s.to_string()).collect(),
            runtime: None,
            enabled: true,
            autostart: false,
            tools: Vec::new(),
            config_ui: Some(
                ui_caps
                    .iter()
                    .map(|c| UiField {
                        key: format!("f_{}", c),
                        label: c.to_string(),
                        r#type: "text".to_string(),
                        placeholder: String::new(),
                        options: Vec::new(),
                        hint: String::new(),
                        capability: Some(c.to_string()),
                        value_from: None,
                    })
                    .collect(),
            ),
        }
    }

    /// config_ui 挂过的槽必须出现在 capabilities 里，否则"槽里有、下拉选不到"
    #[test]
    fn declared_caps_unions_config_ui() {
        let caps = declared_caps(&manifest(&["chat"], &["vision", "chat"]));
        assert_eq!(caps, vec!["chat", "vision"]);
    }

    /// 纯靠 config_ui 挂槽（provides 为空）也不能漏 —— 这正是原来的矛盾所在
    #[test]
    fn declared_caps_works_without_provides() {
        let caps = declared_caps(&manifest(&[], &["image"]));
        assert_eq!(caps, vec!["image"]);
    }

    /// 未知取值不丢弃：只警告，避免将来新增能力槽时老 exe 把新插件判死
    #[test]
    fn declared_caps_keeps_unknown_values() {
        let caps = declared_caps(&manifest(&["inference.local"], &[]));
        assert_eq!(caps, vec!["inference.local"]);
        assert!(!config::is_cap_key("inference.local"));
    }
}

/// 汇总所有启用插件声明的工具，返回：
/// - OpenAI 格式的工具数组（直接透传给模型）
/// - 工具名 → provider_id 的路由表（模型发起调用时据此找到实现方）
///
/// 核心不含任何工具实现，只负责“声明透传 + 调用路由”，符合插件可拆换原则。
/// 返回：统一规格的插件工具（`origin = Plugin(插件id)`）+ 工具名 → provider_id 路由表。
///
/// 注意这里**不**跳过被禁用的插件：设置页要把它们列出来（标注未生效），
/// 用户才知道为什么工具没出现。是否可用的过滤交给调用方按 `origin` 判断。
pub fn collect_tools(
    list: &[Plugin],
) -> (Vec<crate::tools::ToolSpec>, HashMap<String, String>) {
    let mut tools = Vec::new();
    let mut route = HashMap::new();
    for p in list {
        let pid = provider_id_of(&p.manifest.id);
        for t in &p.manifest.tools {
            let params = if t.parameters.is_null() {
                serde_json::json!({ "type": "object", "properties": {} })
            } else {
                t.parameters.clone()
            };
            tools.push(crate::tools::ToolSpec {
                name: t.name.clone(),
                description: t.description.clone(),
                parameters: params,
                config_ui: t.config_ui.clone().unwrap_or_default(),
                origin: crate::tools::ToolOrigin::Plugin(p.manifest.id.clone()),
                vision_output: t.vision_output,
            });
            route.insert(t.name.clone(), pid.clone());
        }
    }
    (tools, route)
}

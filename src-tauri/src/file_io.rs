//! 本地文件读写工具模块（独立模块，方便后续扩展）。
//!
//! 为什么做成独立模块而非插件（sidecar）：
//! - 文件操作是确定性、无外部依赖的本地操作，按 `tools.rs` 头部约定本应属内置工具；
//! - 插件的 sidecar + 端口 + HTTP 对纯 FS 操作是纯开销，且带来进程生命周期/端口冲突等失败面；
//! - 审批闸门与结果截断都在 Agent 循环层统一施加，内置与插件拿到的护栏完全相同，
//!   因此"做成插件"不会换来更多安全，却要背沉重运行时；
//! - 独立成文件后，扩展（write_file / list_dir / grep / get_recent_media 等）只动本模块，
//!   不动 `tools.rs` 主干，符合项目"巨石拆分"的方向。
//!
//! 当前状态：只读四件套 + 一个受控写入（`write_file`）。
//! - `read_file` / `read_clipboard`：面向具体目标的内容读取，默认需要审批；
//! - `glob` / `search_content`：以「当前激活工作空间」为根的只读检索，默认无需审批，
//!   未设置工作空间时直接提示先设置；
//! - `write_file` / `edit_file`：只写（改）当前激活工作空间内 —— 强制审批 + 父目录自动创建 +
//!   原子写，且目标目录**不受 git 管理**时额外留一份 `.bak`（`.git` 只检测、绝不创建）；
//!   `write_file` 是**整文件覆盖**（新建 / 整体重写），`edit_file` 是**局部替换**
//!   （改一小段的首选 —— 整文件重写太笨重，模型会抗拒调用）。

use serde_json::{json, Value as Json};
use std::path::{Path, PathBuf};

use crate::config::{active_workspace_path, AppConfig};
use crate::tools::BuiltinCtx;
use crate::tools::BuiltinTool;
use crate::AppState;
use tauri::Manager;

/// 单次读取允许的最大文件字节数。超过则拒绝整块读，要求用 offset/limit 分段，
/// 避免把数 GB 文件整块读进内存。
const MAX_READ_BYTES: u64 = 50 * 1024 * 1024;

/// 单次写入允许的最大字节数。写入有副作用，一次灌入过大体量既难在审批弹窗里审阅，
/// 也容易失控覆盖掉用户的重要文件，超过直接拒绝、要求分次写。
const MAX_WRITE_BYTES: usize = 1024 * 1024;

/// 本模块对外暴露的工具清单（合并进 `builtin_tools()`）。
pub fn file_tools() -> Vec<BuiltinTool> {
    vec![
        BuiltinTool {
            name: "read_file",
            description: "读取本地纯文本文件的内容（代码、日志、笔记、配置等），用于跨文件问答或把它贴进上下文。\
                只支持文本文件，二进制（图片/视频/压缩包）会明确报错。按行分页返回（带行号）：大文件先用 search_content 定位目标行号，再用 offset 直达那一行，不要从头逐页翻。\
                【path 规则】必须是相对当前工作空间的完整路径（如 src/main.rs、docs/note.md）或完整绝对路径；不要只给一个不带目录的文件名来碰运气——不知道确切路径就先用 glob 定位，拿到相对路径后再读。\
                调用前会弹窗请你确认文件路径——请确认你确实想让助手读取该文件。",
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "文件绝对路径，如 C:\\Users\\me\\notes.txt；不要只传一个不带目录的文件名" },
                    "offset": { "type": "integer", "description": "从第几行开始读（行号从 1 起，默认 1）。先用 search_content 拿到目标行号再传 offset 可直达，不必从头翻页。别名 start_line 同义" },
                    "limit": { "type": "integer", "description": "最多返回多少行，默认 200，上限 500。也可用 end_line（结束行，含端点）代替" },
                    "start_line": { "type": "integer", "description": "offset 的别名（起始行，1 起）" },
                    "end_line": { "type": "integer", "description": "结束行（含端点）；与 start_line 搭配使用" }
                },
                "required": ["path"]
            }),
        },
        BuiltinTool {
            name: "read_clipboard",
            description: "读取系统剪贴板里的纯文本内容（你刚复制的文字）。当你说\"用我刚复制的那段\"或\"照着剪贴板改\"时调用。无参数。\
                剪贴板可能含敏感信息，调用前会弹窗请你确认。",
            parameters: json!({ "type": "object", "properties": {}, "required": [] }),
        },
        BuiltinTool {
            name: "glob",
            description: "在工作空间内按文件名模式搜索文件（支持 `**/*.rs`、`src/**/*.ts` 等 glob 语法），返回匹配的文件路径列表。\
                当你想\"找某个文件 / 某类文件\"，或需要先定位再读取 / 编辑时调用。以左侧「工作空间」Tab 设定的工作空间为基准；\
                未设置工作空间时会明确提示先在 Tab 设置。\
                返回值会**附带当前工作空间的根目录路径**，所以当你被问到或需要确认「当前在哪个工作空间 / 工作目录是什么」时，\
                直接用宽松模式（如 `**/*`）调用本工具即可获知，不要回答无法获取。\
                只读、不读取文件内容，默认不需要确认。\
                参数：pattern（相对工作空间的文件名模式，必填）、limit（最多返回条数，默认 500，上限 2000）。",
            parameters: json!({
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "description": "相对工作空间的 glob 模式，如 **/*.rs、src/**/*.ts、README.md" },
                    "limit": { "type": "integer", "description": "最多返回多少条，默认 500，上限 2000" }
                },
                "required": ["pattern"]
            }),
        },
        BuiltinTool {
            name: "search_content",
            description: "在工作空间内按正则表达式搜索文件内容，返回匹配的行（含相对路径与行号）。\
                当你想\"找包含某段文字 / 某个函数 / 某个 TODO 的代码\"时调用。以工作空间为根，\
                自动跳过 .git / node_modules / target / dist 等大目录与二进制文件。只读，默认不需要确认。\
                参数：query（正则，如 `fn \\w+` 或 `TODO|Fixme`，必填）、\
                path（可选文件名过滤，默认 `**`）、max_results（默认 50，上限 200）、context（命中行上下各几行，默认 0）。",
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "正则表达式，如 fn \\w+、TODO|Fixme、error\\(\"" },
                    "path": { "type": "string", "description": "文件名过滤（glob），只在这些文件里搜，默认 **（全部）" },
                    "max_results": { "type": "integer", "description": "最多返回多少处匹配，默认 50，上限 200" },
                    "context": { "type": "integer", "description": "命中行上下各附带几行上下文，默认 0" }
                },
                "required": ["query"]
            }),
        },
        BuiltinTool {
            name: "write_file",
            description: "把文本内容写入【当前激活工作空间】内的文件，用于新建文件，或整体重写已有文件。\
                只写 UTF-8 文本。路径为相对工作空间的路径（如 src/main.rs、notes.txt），\
                越出工作空间、指向系统目录或应用自身数据目录一律拒绝。\
                注意：overwrite 是**整文件覆盖**——修改已有文件时必须先 read_file 读全文，改好后再整体写回，本工具不做局部替换；只改动其中一小段时请改用 edit_file。另外，整文件重写大文件时 content 会非常大，容易在传输中被截断导致写入失败，大文件请优先用 edit_file 局部修改或分次 append。\
                父目录不存在时自动创建；覆盖已有文件前会先写临时文件再原子替换，\
                若该文件所在目录不受 git 管理，还会额外留一份「<文件名>.bak」便于撤回。\
                调用前一定会弹窗请你确认——请确认你确实想让助手修改该文件。\
                参数：path（相对工作空间的路径，必填）、content（要写入的文本，必填）、\
                mode（overwrite 覆盖 / append 追加，默认 overwrite）。",
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "相对工作空间的路径，如 src/main.rs、notes.txt" },
                    "content": { "type": "string", "description": "要写入的 UTF-8 文本内容" },
                    "mode": { "type": "string", "description": "overwrite（默认，覆盖或新建）/ append（末尾追加）" }
                },
                "required": ["path", "content"]
            }),
        },
        BuiltinTool {
            name: "edit_file",
            description: "修改工作空间内已有文件的**某一小段**：把 old_string 精确替换为 new_string。\
                这是「改文件」的首选方式——不必像 write_file 那样整文件重写，只需给出改动的那几行。\
                old_string 必须与原文完全一致（含缩进与换行）且在文件中唯一匹配；\
                匹配到多处会报错，可补充更多上下文使其唯一，或传 replace_all=true 替换全部。\
                只改 UTF-8 文本文件，目标必须已存在（新建文件请用 write_file）。\
                护栏与 write_file 相同：强制审批、只改工作空间内、原子写、非 git 目录留 .bak。\
                参数：path（相对工作空间的路径，必填）、old_string（要被替换的原文，必填）、\
                new_string（替换后的文本，必填，传空串表示删除这一段）、replace_all（可选，默认 false）。",
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "相对工作空间的路径，如 src/main.rs" },
                    "old_string": { "type": "string", "description": "要被替换的原文，必须与文件内容完全一致（含缩进与换行）" },
                    "new_string": { "type": "string", "description": "替换后的新文本；传空串表示删掉这一段" },
                    "replace_all": { "type": "boolean", "description": "匹配到多处时是否全部替换，默认 false（要求唯一匹配）" }
                },
                "required": ["path", "old_string", "new_string"]
            }),
        },
    ]
}

/// 工具分发：返回 Some(结果) 表示命中本模块工具；None 表示不是。
/// `ctx` 用于读取工作空间根目录（来自 `config::active_workspace_path`）。
pub fn run_file_tool(name: &str, args: &Json, ctx: &BuiltinCtx) -> Option<String> {
    match name {
        "read_file" => Some(read_file(args, ctx)),
        "read_clipboard" => Some(read_clipboard(args)),
        "glob" => Some(glob_files(args, ctx)),
        "search_content" => Some(search_content(args, ctx)),
        "write_file" => Some(write_file(args, ctx)),
        "edit_file" => Some(edit_file(args, ctx)),
        _ => None,
    }
}

/// 从运行上下文取出用户设定的（当前激活）工作空间根目录。
/// 未设定 / 路径为空 / 目录已不存在 → 返回 None（调用方据此提示先设置工作空间）。
pub(crate) fn workspace_root(ctx: &BuiltinCtx) -> Option<PathBuf> {
    let state = ctx.app.state::<AppState>();
    let cfg = state.config.lock().ok()?;
    let d = active_workspace_path(&cfg)?;
    let d = d.trim();
    if d.is_empty() {
        return None;
    }
    let p = PathBuf::from(d);
    if p.is_dir() {
        Some(p)
    } else {
        None
    }
}

/// 写入工作空间内的文本文件。
///
/// 护栏由外到内：
/// 1. **审批**：由 `agent::default_requires_approval` 强制弹窗（本函数不重复判断）；
/// 2. **白名单**：解析后必须落在工作空间根目录内，且不得是应用自身数据目录；
/// 3. **父目录自动创建**（限定在工作空间内，故安全）；
/// 4. **原子写**：先写同目录临时文件再 rename，避免写一半断电留下残文件；
/// 5. **.bak 兜底**：目标已存在且所在目录不受 git 管理时，覆盖前留一份 `<文件名>.bak`。
fn write_file(args: &Json, ctx: &BuiltinCtx) -> String {
    // 一个参数都没有（不是"缺 path"，而是整包 arguments 为空）
    if is_empty_args(args) {
        return "写入失败：你这次调用**没有携带任何参数**。\
                请重新调用 write_file，完整填写 path（相对工作空间的路径，如 src/main.rs）\
                与 content（要写入的文本）。".to_string();
    }
    let rel = pick_any(args, PATH_KEYS).unwrap_or("").trim();
    if rel.is_empty() {
        // 记下实际入参：模型对"路径"的键名不统一，有日志才看得见它用了什么
        crate::config::log_line(
            &ctx.app,
            &format!(
                "write_file: 缺少 path，实际收到的参数：{}",
                args.to_string().chars().take(200).collect::<String>()
            ),
        );
        return "写入失败：缺少 path 参数（相对工作空间的路径，如 src/main.rs）".to_string();
    }
    let content = match pick_any(args, CONTENT_KEYS) {
        Some(c) => c,
        None => {
            crate::config::log_line(
                &ctx.app,
                &format!(
                    "write_file: 缺少 content，实际收到的参数：{}",
                    args.to_string().chars().take(200).collect::<String>()
                ),
            );
            return "写入失败：缺少 content 参数（要写入的文本）".to_string();
        }
    };
    let mode = args
        .get("mode")
        .and_then(|v| v.as_str())
        .unwrap_or("overwrite")
        .trim()
        .to_lowercase();
    if mode != "overwrite" && mode != "append" {
        return "写入失败：mode 只能是 overwrite 或 append".to_string();
    }
    if content.len() > MAX_WRITE_BYTES {
        return format!(
            "写入失败：内容过大（{} 字节，上限 {} 字节），请分次写入",
            content.len(),
            MAX_WRITE_BYTES
        );
    }

    let root = match workspace_root(ctx) {
        Some(r) => r,
        None => {
            return "尚未设置工作空间：请先在「工作空间」Tab 指定一个目录，write_file 只能写在工作空间内。"
                .to_string()
        }
    };

    let target = match resolve_within(&root, rel) {
        Ok(t) => t,
        Err(e) => return format!("写入失败：{}", e),
    };

    // 应用自身数据目录硬拒：不能让模型改写自己的配置（config.json / workspaces.json 等）。
    if let Ok(data_dir) = ctx.app.path().app_data_dir() {
        if target.starts_with(&data_dir) {
            return "写入失败：不允许写入应用自身的数据目录（配置与用户数据所在处）。".to_string();
        }
    }

    // append：先把原文本读出来再拼接（只处理文本，非 UTF-8 在此暴露并报错）
    let final_text = if mode == "append" && target.exists() {
        match std::fs::read_to_string(&target) {
            Ok(old) => format!("{}{}", old, content),
            Err(e) => {
                return format!("写入失败：读取原文件以追加失败（可能不是 UTF-8 文本）：{}", e)
            }
        }
    } else {
        content.to_string()
    };

    let n = match persist_text(&target, &final_text) {
        Ok(n) => n,
        Err(e) => return format!("写入失败：{}", e),
    };

    // 工作空间树可能变了：通知文件管理器刷新（展开状态前端保持）
    crate::events::emit_ws_mutated(&ctx.app);

    let shown = target
        .strip_prefix(&root)
        .unwrap_or(&target)
        .to_string_lossy()
        .replace('\\', "/");
    format!("已写入 {}（{} 字节，mode={}）", shown, n, mode)
}

/// 落盘（`write_file` / `edit_file` **共用**）：父目录自动创建 → .bak 兜底 → 原子写。
/// 返回实际写入的字节数。
fn persist_text(target: &Path, text: &str) -> Result<usize, String> {
    // 父目录不存在则自动创建（已限定在工作空间内，故安全）
    if let Some(parent) = target.parent() {
        if !parent.exists() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("无法创建父目录 {}：{}", parent.display(), e))?;
        }
    }

    // .bak 兜底：仅当文件已存在、且所在目录不受 git 管理（git 回滚更可靠，不必留垃圾）
    if target.exists() && !has_git_above(target) {
        let bak = target.with_file_name(format!(
            "{}.bak",
            target
                .file_name()
                .map(|n| n.to_string_lossy())
                .unwrap_or_default()
        ));
        std::fs::copy(target, &bak)
            .map_err(|e| format!("备份原文件到 {} 失败：{}", bak.display(), e))?;
    }

    // 原子写：同目录临时文件 → rename 替换
    let tmp = target.with_file_name(format!(".tmp-write-{}", now_millis()));
    if let Err(e) = std::fs::write(&tmp, text) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("写临时文件失败：{}", e));
    }
    if let Err(e) = std::fs::rename(&tmp, target) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("替换目标文件失败：{}", e));
    }
    Ok(text.len())
}

/// 局部替换：把已有文件里的 `old_text` 精确替换为 `new_text`。
///
/// 这是「改文件」的正解：`write_file` 是**整文件覆盖**，改一处也要重写全文，
/// 模型因此抗拒调用；本工具只需给出改动的那几行，成本低得多。
/// 护栏与 `write_file` 完全一致（审批 / 白名单 / 原子写 / .bak 共用 `persist_text`）。
/// 取字符串参数：按候选键名**依次尝试**，命中第一个即返回。
///
/// 为什么需要：模型**并不总是照 schema 声明的名字输出**。实测日志里它给的是
/// `old_string` / `new_string` —— 那是主流编辑工具（及其训练语料）的命名习惯；
/// 而 schema 声明的是 `old_text`，于是 `args.get("old_text")` 取不到，
/// 表现为「缺少 old_text 参数」。**JSON 合法 ≠ 键名正确**。
///
/// 这里把常见写法都列上，换模型也不至于再踩同一个坑。
fn pick_any<'a>(args: &'a Json, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .filter_map(|k| args.get(*k).and_then(|v| v.as_str()))
        .next()
}

/// `edit_file` 的「要被替换的原文」候选键名（按优先级）。
///
/// 实测模型用过的名字：`old_string`（主流）、`old_text`、`oldText`、**`pattern`**。
/// 候选宁可多列几个 —— 漏一个就是一次「缺少参数」的失败往返。
const OLD_KEYS: &[&str] = &[
    "old_string",
    "old_text",
    "oldText",
    "oldStr",
    "old",
    "pattern",
    "search",
    "find",
    "original",
    "before",
    "target",
    "from",
];

/// `edit_file` 的「替换后的新文本」候选键名（按优先级）。
const NEW_KEYS: &[&str] = &[
    "new_string",
    "new_text",
    "newText",
    "newStr",
    "new",
    "replace",
    "replacement",
    "content",
    "to",
    "after",
];

/// **所有文件工具**的「路径」候选键名。
///
/// 模型对"路径"的叫法同样不统一：`path` 之外还见过 `file_path` / `filePath` / `file` /
/// `filename` / `target`。`read_file` / `write_file` / `edit_file` 共用这一份。
const PATH_KEYS: &[&str] = &[
    "path",
    "file_path",
    "filePath",
    "file",
    "filename",
    "fileName",
    "target",
];

/// `write_file` 的「文件内容」候选键名。
const CONTENT_KEYS: &[&str] = &["content", "text", "data", "body", "code"];

/// 参数整体为空：模型发起了工具调用，但 `arguments` **一个字段都没带**。
///
/// 流式下 `arguments` 是分块回传的（见 `provider::stream_chat_with_tools` 按 index 累加），
/// 累加逻辑本身正确 —— 出现空值通常是**上游 provider / 中转没有把 arguments 回传**。
fn is_empty_args(args: &Json) -> bool {
    args.as_object().map_or(true, |o| o.is_empty())
}

fn edit_file(args: &Json, ctx: &BuiltinCtx) -> String {
    // 一个参数都没有（不是"缺 path"，而是整包 arguments 为空）
    if is_empty_args(args) {
        return "修改失败：你这次调用**没有携带任何参数**。\
                请重新调用 edit_file，完整填写 path、old_string（要被替换的原文）\
                与 new_string（替换后的文本）。".to_string();
    }
    let rel = pick_any(args, PATH_KEYS).unwrap_or("").trim();
    if rel.is_empty() {
        return "修改失败：缺少 path 参数（相对工作空间的路径，如 src/main.rs）".to_string();
    }
    // 按候选键名依次尝试（模型实际输出 old_string / new_string，见 pick_any 的说明）
    let old_text = match pick_any(args, OLD_KEYS) {
        Some(s) if !s.is_empty() => s,
        _ => {
            // 留下原始入参：此前反复踩这个坑，必须能看到模型到底传了什么
            crate::config::log_line(
                &ctx.app,
                &format!(
                    "edit_file: 缺少要替换的原文，实际收到的参数：{}",
                    args.to_string().chars().take(200).collect::<String>()
                ),
            );
            return "修改失败：缺少 old_string 参数（要被替换的原文）".to_string();
        }
    };
    // 新文本允许为空串 —— 语义是「把这一段删掉」
    let new_text = pick_any(args, NEW_KEYS).unwrap_or("");
    let replace_all = args
        .get("replace_all")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let root = match workspace_root(ctx) {
        Some(r) => r,
        None => {
            return "尚未设置工作空间：请先在「工作空间」Tab 指定一个目录，edit_file 只能改工作空间内的文件。"
                .to_string()
        }
    };
    let target = match resolve_within(&root, rel) {
        Ok(t) => t,
        Err(e) => return format!("修改失败：{}", e),
    };

    // 应用自身数据目录硬拒（同 write_file）
    if let Ok(data_dir) = ctx.app.path().app_data_dir() {
        if target.starts_with(&data_dir) {
            return "修改失败：不允许改动应用自身的数据目录（配置与用户数据所在处）。".to_string();
        }
    }
    if !target.is_file() {
        return format!(
            "修改失败：{} 不存在或不是文件（edit_file 只改已有文件；新建请用 write_file）",
            rel
        );
    }

    let src = match std::fs::read_to_string(&target) {
        Ok(s) => s,
        Err(e) => return format!("修改失败：读取原文件失败（可能不是 UTF-8 文本）：{}", e),
    };

    let hits = src.matches(old_text).count();
    if hits == 0 {
        // **给出具体诊断**：模型之所以反复 read 碰运气，是因为它不知道自己的片段和原文差在哪。
        // 这里直接指出首行在文件里的位置，并给它一条出路（整体重写），避免陷入 read 死循环。
        let first = old_text.lines().next().unwrap_or("").trim();
        let diag = if first.is_empty() {
            String::new()
        } else {
            match src.lines().position(|l| l.trim() == first) {
                Some(i) => format!(
                    "\n诊断：你给的片段**首行**在文件第 {} 行出现了，但紧随其后的内容与你的片段不一致 —— \
                     常见原因是缩进或换行差异。请以 read_file 读到的原文为准逐字复制，不要凭记忆重写。",
                    i + 1
                ),
                None => "\n诊断：连片段的首行都没在文件中找到 —— 这段很可能已被改动或删除。\
                         请勿再对同一处重复调用 edit_file，先 read_file 确认当前内容。".to_string(),
            }
        };
        return format!(
            "修改失败：在 {} 中未找到要替换的内容。\n两种常见原因：① old_string 与原文不完全一致（含缩进与换行）；\n\
             ② 这段已经被改过了 —— 若你前一步刚替换过它，请勿重复调用。{}\n\
             若反复匹配不上，请改用 write_file **整体重写**该文件（比反复局部替换可靠），或停下来向用户说明。",
            rel,
            diag
        );
    }
    if hits > 1 && !replace_all {
        return format!(
            "修改失败：old_text 匹配到 {} 处，无法判断改哪一处。\
             请补充更多上下文使其唯一，或传 replace_all=true 替换全部",
            hits
        );
    }

    let out = if replace_all {
        src.replace(old_text, new_text)
    } else {
        src.replacen(old_text, new_text, 1)
    };
    if out.len() > MAX_WRITE_BYTES {
        return format!(
            "修改失败：改后内容过大（{} 字节，上限 {} 字节）",
            out.len(),
            MAX_WRITE_BYTES
        );
    }

    let n = match persist_text(&target, &out) {
        Ok(n) => n,
        Err(e) => return format!("修改失败：{}", e),
    };

    crate::events::emit_ws_mutated(&ctx.app);

    let shown = target
        .strip_prefix(&root)
        .unwrap_or(&target)
        .to_string_lossy()
        .replace('\\', "/");
    format!(
        "已修改 {}（替换 {} 处，改后 {} 字节）",
        shown,
        if replace_all { hits } else { 1 },
        n
    )
}

/// Windows 路径归一化（§16.10）：去掉 canonicalize 产生的 verbatim 前缀。
///
/// `Path::canonicalize` 在 Windows 上返回 `\\?\D:\...`（verbatim 前缀），
/// 而模型/用户给的绝对路径是 `D:\...`——`Path::starts_with` 按组件比较，
/// `\\?\D:` 与 `D:` 是不同前缀组件，**永远不等**。这是「read 能读、edit
/// 却报路径越界」的真凶（read 结果里显示的绝对路径被模型照抄给 edit）。
fn normalize_path(p: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let s = p.as_os_str().to_string_lossy();
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{}", rest));
        }
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    p
}

/// 边界感知的「target 在 root 内」判断（§16.10）：
/// Windows 下大小写不敏感（NTFS 保留大小写但不区分），且按分隔符对齐边界
/// （纯字符串前缀会误判 `D:\AI\RWKV2` 在 `D:\AI\RWKV` 内）。
fn within_root(root: &Path, target: &Path) -> bool {
    #[cfg(windows)]
    {
        // 分隔符归一：模型路径可能带正斜杠（我们在解析时统一转过 /），
        // canonicalize 的根是反斜杠——字符串比较前必须归一
        let norm = |s: String| s.replace('/', "\\").to_lowercase();
        let r = norm(root.to_string_lossy().into_owned());
        let t = norm(target.to_string_lossy().into_owned());
        t == r || t.starts_with(&format!("{r}\\"))
    }
    #[cfg(not(windows))]
    {
        target.starts_with(root)
    }
}

/// 把用户给的路径解析到工作空间内：相对路径按工作空间拼接并逐段规范化（`..` 不得越界），
/// 绝对路径则必须整体落在工作空间根目录内。任何越过根目录的情况都直接报错。
pub(crate) fn resolve_within(root: &Path, rel: &str) -> Result<PathBuf, String> {
    // 根目录先规范化：后续所有 starts_with 都基于**真实路径**比较。
    let root = normalize_path(root.canonicalize().unwrap_or_else(|_| root.to_path_buf()));
    let rel = rel.trim().replace('\\', "/");
    if Path::new(&rel).is_absolute() {
        let c = PathBuf::from(&rel);
        return if within_root(&root, &c) {
            ensure_within(&root, &c)
        } else {
            // 带上双方路径与出路指引（§16.10）：read 可读任意位置，
            // 写入仅限工作空间——模型看到这句就知道该切工作空间或用相对路径
            Err(format!(
                "路径越界：绝对路径 {} 不在当前工作空间内（工作空间：{}）。\
                 读取不限位置，但写入/编辑仅限工作空间内——\
                 请切换工作空间到该目录，或改用相对工作空间的路径。",
                c.display(),
                root.display()
            ))
        };
    }
    let mut out = root.clone();
    for seg in rel.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if !out.pop() || !within_root(&root, &out) {
                    return Err("路径越界（.. 超出了工作空间根目录）".to_string());
                }
            }
            s => out.push(s),
        }
    }
    if !within_root(&root, &out) {
        return Err("路径越界（解析后不在工作空间内）".to_string());
    }
    // 上面全是**字符串级**判断，只能挡住 `..` 这一种越界，挡不住符号链接：
    // 工作空间里放一个指向外部的 symlink，字符串上看还"在"工作空间内，
    // 真实落点却在外面。因此最后必须让操作系统解析真实路径再判一次。
    ensure_within(&root, &out)
}

/// 校验解析后的路径**真实落点**仍在工作空间内（防符号链接逃逸）。
///
/// 参考 mini_agent `checkpoint.py::_resolve()`：先 `realpath` 再判断是否逃逸。
fn ensure_within(root: &Path, target: &Path) -> Result<PathBuf, String> {
    // 已存在 → 直接解析真实路径
    if let Ok(c) = target.canonicalize() {
        let c = normalize_path(c);
        return if within_root(root, &c) {
            Ok(c)
        } else {
            Err("路径越界（符号链接指向工作空间之外）".to_string())
        };
    }
    // 尚不存在（新建文件）：canonicalize 已存在的**最深祖先**，再拼回剩余部分。
    // 不做这一步，"写一个新文件"就完全绕过了真实路径检查。
    let mut anchor = target.to_path_buf();
    let mut rest: Vec<std::ffi::OsString> = Vec::new();
    while anchor.canonicalize().is_err() {
        match anchor.file_name().map(|n| n.to_os_string()) {
            Some(name) => {
                rest.push(name);
                if !anchor.pop() {
                    break;
                }
            }
            None => break,
        }
    }
    let base = normalize_path(anchor
        .canonicalize()
        .map_err(|e| format!("路径解析失败：{}", e))?);
    if !within_root(root, &base) {
        return Err("路径越界（解析后不在工作空间内）".to_string());
    }
    let mut out = base;
    for name in rest.into_iter().rev() {
        out.push(name);
    }
    Ok(out)
}

/// 目标所在目录是否受 git 管理：从它开始逐级向上查找 `.git`
/// （目录或文件都算 —— worktree / submodule 的 `.git` 可能是文件）。
///
/// 只**读取**判断，绝不创建 `.git`：是否纳入版本控制是用户自己的决定。
/// 用途：已被 git 管理的目录用 git 回滚更可靠，就不必再留 `.bak` 污染工作区。
fn has_git_above(target: &Path) -> bool {
    let mut dir = target.parent().map(|p| p.to_path_buf());
    while let Some(d) = dir {
        if d.join(".git").exists() {
            return true;
        }
        dir = d.parent().map(|p| p.to_path_buf());
    }
    false
}

/// 临时文件名后缀（毫秒级即可，避免为此引入随机 crate）。
fn now_millis() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

/// 生成物落盘策略：按类型映射到工作空间下的子目录。
///
/// 工作空间未设置时返回 None（调用方回落到各自默认目录，如 `app_data_dir/videos`）。
/// 类型 → 子目录的映射**集中在此一处**，后续调整（统一进一个 dir、新增类型如 audio/pdf）
/// 只改这个函数，不散落到各生成入口 —— 这正是「落点策略方便修改 / 扩展」的落点。
pub fn output_dir_for(cfg: &AppConfig, kind: &str) -> Option<PathBuf> {
    let ws = active_workspace_path(cfg)?;
    let ws = ws.trim();
    if ws.is_empty() {
        return None;
    }
    let sub = match kind {
        "image" => "images",
        "video" => "videos",
        "audio" => "audios",
        "doc" => "docs",
        _ => "files",
    };
    Some(PathBuf::from(ws).join(sub))
}

/// 路径护栏：规范化 + （可选）白名单校验。
///
/// v1：只做 canonicalize（顺带拦掉 `..` 越界与不存在的路径）。
/// 白名单（`ALLOWED_ROOTS`）当前为空 = 不限制；这是为 write_file 预留的扩展点——
/// 写入时此处将强制校验落盘路径必须在白名单内（拒绝系统目录、应用自身数据目录等）。
fn guard_path(raw: &str, _kind: &str) -> Result<PathBuf, String> {
    let p = Path::new(raw.trim());
    if p.as_os_str().is_empty() {
        return Err("路径为空".to_string());
    }
    match std::fs::canonicalize(p) {
        Ok(canon) => Ok(canon),
        Err(e) => Err(format!("无法访问路径「{}」：{}", raw, e)),
    }
}

/// 解析 `read_file` 的目标路径。
///
/// 顺序（**刻意与其他文件工具保持同一基准**）：
/// 1. 先当「相对**工作空间**的路径」—— 这样 `glob` 返回的 `src/main.rs` 可以直接拿来读；
/// 2. 再退回绝对路径 / 相对进程目录 —— 保留读取工作空间之外文件的能力；
/// 3. 都找不到 → 返回**带引导**的错误文案，而不是干巴巴的系统报错。
///
/// 此前 `read_file` 只按进程目录解析相对路径，而 `glob` / `write_file` / `edit_file`
/// 按工作空间解析 —— **两套基准不一致**，模型即便正确地传了 glob 给的相对路径也读不到，
/// 于是反复失败、最后退化成"只传文件名"去碰运气。
fn resolve_read_path(raw: &str, ctx: &BuiltinCtx) -> Result<PathBuf, String> {
    // 1) 工作空间相对路径（与 glob / write_file / edit_file 同一基准）
    if let Some(root) = workspace_root(ctx) {
        let rel = raw.trim().replace('\\', "/");
        let cand = root.join(rel.trim_start_matches('/'));
        if cand.exists() {
            return Ok(cand);
        }
    }
    // 2) 绝对路径 / 相对进程目录
    if let Ok(p) = guard_path(raw, "read") {
        return Ok(p);
    }
    // 3) 引导性失败 —— **顺手替它把路径找出来**：
    // 模型常只给文件名，与其让它自己再调一次 glob，不如直接把候选路径告诉它，
    // 省掉一轮往返，也避免它继续拿文件名反复试（这正是此前"一直读"的来源）。
    if let Some(root) = workspace_root(ctx) {
        let cands = find_by_name(&root, raw);
        if !cands.is_empty() {
            return Err(format!(
                "读取失败：未找到「{}」。但在工作空间里找到同名文件：{}。\
                 \n请改用这里的确切路径重试，不要只传文件名。",
                raw,
                cands.join("、")
            ));
        }
    }
    Err(format!(
        "读取失败：未找到「{}」。\n请不要只传文件名 —— 先用 glob 在工作空间内定位，\
         拿到它的相对路径（如 src/main.rs）后再传给本工具；或传入完整绝对路径。",
        raw
    ))
}

/// 在工作空间内按**文件名**查找候选路径（最多 5 条）。
///
/// 用途：模型只给了文件名（如 `notes.txt`）时，直接把确切的相对路径告诉它，
/// 免得它自己再调一次 glob —— 省一轮往返，也避免反复用文件名去碰运气。
fn find_by_name(root: &Path, raw: &str) -> Vec<String> {
    let name = raw
        .replace('\\', "/")
        .split('/')
        .filter(|s| !s.is_empty())
        .last()
        .unwrap_or("")
        .to_string();
    if name.is_empty() {
        return Vec::new();
    }
    let pattern = format!(
        "{}/**/{}",
        root.display().to_string().replace('\\', "/"),
        name
    );
    let mut out = Vec::new();
    if let Ok(paths) = glob::glob(&pattern) {
        for p in paths.flatten() {
            if p.is_file() {
                let rel = p
                    .strip_prefix(root)
                    .unwrap_or(&p)
                    .to_string_lossy()
                    .replace('\\', "/");
                if !out.contains(&rel) {
                    out.push(rel);
                }
            }
            if out.len() >= 5 {
                break;
            }
        }
    }
    out.sort();
    out
}

/// 宽容解析数字参数（§13.15）：模型在 JSON 参数里常把整数写成浮点（200.0）
/// 或字符串（"200"）——`as_u64()` 对两者都返回 None，静默回落默认值，
/// 表现为「所有 offset 都返回同一页」（真机踩过）。int / float（四舍五入）/
/// 数字字符串三者都收。
fn arg_usize(args: &Json, key: &str) -> Option<u64> {
    match args.get(key) {
        Some(Json::Number(n)) => n
            .as_u64()
            .or_else(|| n.as_f64().map(|f| f.round().max(0.0) as u64)),
        Some(Json::String(s)) => s.trim().parse::<u64>().ok(),
        _ => None,
    }
}

/// 解析 read_file 的行区间（§16.7）：
/// - offset 的别名 `start_line`（模型常按其它工具惯例传它）；
/// - `end_line`（含端点）→ 换算为行数 limit = end_line - offset + 1；
/// - 字符串数字 / 浮点都收（arg_usize，§13.15）。
/// 返回 (offset, limit)。未知参数名（两个别名都没命中）时回落默认 1/200——
/// 旧版此处静默回落导致「任意范围都返回同一页」，别名化就是治它。
fn parse_read_range(args: &Json) -> (usize, usize) {
    let offset = arg_usize(args, "offset")
        .or_else(|| arg_usize(args, "start_line"))
        .unwrap_or(1)
        .max(1) as usize;
    let limit = arg_usize(args, "limit")
        .or_else(|| {
            arg_usize(args, "end_line")
                .map(|e| e.saturating_sub(offset as u64).saturating_add(1))
        })
        .unwrap_or(200)
        .clamp(1, 500) as usize;
    (offset, limit)
}

fn read_file(args: &Json, ctx: &BuiltinCtx) -> String {
    // 一个参数都没有（不是"缺 path"，而是整包 arguments 为空）
    if is_empty_args(args) {
        return "读取失败：你这次调用**没有携带任何参数**。\
                请重新调用 read_file 并填写 path（相对工作空间的路径，如 src/main.rs）。".to_string();
    }
    let raw = pick_any(args, PATH_KEYS).unwrap_or("").trim();
    if raw.is_empty() {
        crate::config::log_line(
            &ctx.app,
            &format!(
                "read_file: 缺少 path，实际收到的参数：{}",
                args.to_string().chars().take(200).collect::<String>()
            ),
        );
        return "读取失败：缺少 path 参数（相对工作空间的路径，如 src/main.rs）".to_string();
    }
    let path = match resolve_read_path(raw, ctx) {
        Ok(p) => p,
        Err(guide) => {
            // 只给了文件名：若在工作空间内**唯一匹配**，就直接读它 —— 省掉一轮往返。
            // 模型在长上下文下常退化成只传文件名，与其报错让它重试一次，
            // 不如直接把内容救回来；同时在结果开头提示它下次传完整路径。
            if let Some(root) = workspace_root(ctx) {
                let cands = find_by_name(&root, raw);
                if cands.len() == 1 {
                    let fixed = root.join(&cands[0]);
                    if fixed.is_file() {
                        let mut fixed_args = args.clone();
                        if let Some(obj) = fixed_args.as_object_mut() {
                            obj.insert("path".to_string(), Json::String(cands[0].clone()));
                        }
                        return format!(
                            "（你只给了文件名，已按唯一匹配读取 {}。后续请直接传这个完整相对路径。）\n{}",
                            cands[0],
                            read_file(&fixed_args, ctx)
                        );
                    }
                }
            }
            return guide;
        }
    };

    // 大小护栏：过大文件拒绝整块读，改用 offset/limit 分段
    let meta = match std::fs::metadata(&path) {
        Ok(m) => m,
        Err(e) => return format!("读取失败：无法获取文件信息：{}", e),
    };
    // mtime 秒（§16.9 自动续读的失效判据）；提前算——meta 变量稍后被尾注字符串遮蔽
    let mtime_secs = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs());
    if meta.is_dir() {
        // 传了目录不直接失败（浪费一轮往返），改为列出顶层内容，
        // 让模型挑具体文件再用 read_file 读取。
        return list_dir_contents(&path);
    }
    if meta.len() > MAX_READ_BYTES {
        return format!(
            "读取失败：文件过大（{} 字节，超过上限 {} 字节）。请用 offset/limit 分段读取，或换更小的文件。",
            meta.len(),
            MAX_READ_BYTES
        );
    }

    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) => return format!("读取失败：{}", e),
    };
    let text = match String::from_utf8(bytes) {
        Ok(t) => t,
        Err(_) => {
            return format!(
                "读取失败：「{}」不是文本文件（可能是二进制：图片/视频/压缩包等），无法读取。",
                path.display()
            )
        }
    };

    if text.trim().is_empty() {
        return format!("（空文件：{}）", path.display());
    }

    // 行号分页（§13.14，对标 libr 的 readFile）：offset=起始行（1 起）、limit=行数。
    // 旧版按字符分页且默认 2 万字符，会被上层 12000 截断做「保头拼尾」——续读位置
    // 对不上，模型只能反复试读，轮数被白烧。行号分页 + 自限字符总量后上层截断永不触发。
    let lines: Vec<&str> = text.lines().collect();
    let total = lines.len();
    let mut offset = parse_read_range(args).0;
    let limit = parse_read_range(args).1;
    // §11 统计：非规范形态（别名 / 字符串数字 / 浮点）记一笔
    if args.get("start_line").is_some() || args.get("end_line").is_some() {
        crate::config::log_line(
            &ctx.app,
            &format!("read_file: 使用了别名参数 start_line/end_line，解析为 offset={offset} limit={limit}"),
        );
    }
    // 自动续读（§16.9）：模型屡教不改地重复「read+路径」（指引埋在 200 行末尾
    // 看不见 + offset 非必填 + 弱模型服从性低）——与其每次返回同一页，
    // 不如把重复变成分页：同一会话内对同一文件的无 offset 重复读取，
    // 自动从上次停止处继续（文件 mtime 变了则重置）。重读开头传 offset=1。
    let mut auto_continued: Option<usize> = None;
    if arg_usize(args, "offset").is_none() && arg_usize(args, "start_line").is_none() {
        use tauri::Manager;
        let state = ctx.app.state::<crate::AppState>();
        let key = format!("{}|{}", ctx.conv_id, path.display());
        let pages = state.read_pages.lock().unwrap_or_else(|e| e.into_inner());
        if let (Some(mt), Some((mt0, next))) = (mtime_secs, pages.get(&key).copied()) {
            if mt == mt0 {
                offset = next;
                auto_continued = Some(next);
            }
        }
    }
    if offset > total {
        // 带「行/字符」双口径：模型若按旧字符语义传了大数，一轮内即可自纠
        return format!(
            "offset 超出范围：{} 共 {} 行（{} 字符）。offset 按**行号**计（1 起，最大 {}）；
若你刚才按字符位置传的，请改传行号——可先用 search_content 定位目标行。",
            path.display(),
            total,
            text.chars().count(),
            total
        );
    }
    // 字符护栏：即使 500 行，总量也压在 11000 内（截在行边界），
    // 保证 truncate_tool_result（默认 12000）永远不会再来拼一次头尾
    const PAGE_CHAR_CAP: usize = 11_000;
    let mut out = String::new();
    let mut last_line = offset - 1;
    let mut stopped_by_cap = false;
    for (idx, line) in lines.iter().enumerate().skip(offset - 1).take(limit) {
        let numbered = format!("{:>5}| {}", idx + 1, line);
        if out.chars().count() + numbered.chars().count() + 2 > PAGE_CHAR_CAP {
            stopped_by_cap = true;
            break;
        }
        out.push_str(&numbered);
        out.push('\n');
        last_line = idx + 1;
    }
    let mut meta = format!("（{} 第 {}-{} 行 / 共 {} 行", path.display(), offset, last_line, total);
    if last_line < total {
        meta.push_str(&format!(
            "；继续读传 offset={}{}）",
            last_line + 1,
            if stopped_by_cap {
                "（本页因单行过长提前截断，可减小 limit 或用 search_content 定位目标行）"
            } else {
                ""
            }
        ));
    } else {
        meta.push_str("；已到末尾）");
    }
    // 记录续读位置（§16.9）：读到末尾就清掉（下次从头）
    {
        use tauri::Manager;
        let state = ctx.app.state::<crate::AppState>();
        let key = format!("{}|{}", ctx.conv_id, path.display());
        let mut pages = state.read_pages.lock().unwrap_or_else(|e| e.into_inner());
        if last_line < total {
            if let Some(mt) = mtime_secs {
                pages.insert(key, (mt, last_line + 1));
            }
        } else {
            pages.remove(&key);
        }
    }
    // 顶部指引（§16.9）：续读指令埋在 200 行末尾会被「迷失在中段」——
    // 放到结果最前面模型才看得到
    let head = if last_line < total {
        let cont = match auto_continued {
            Some(n) => format!(
                "（检测到重复读取同一文件，已自动从上次停止的第 {n} 行继续；重读开头请传 offset=1）"
            ),
            None => format!("续读下一页：read_file(path, offset={})", last_line + 1),
        };
        format!("【文件共 {total} 行；本次第 {offset}-{last_line} 行。{cont}】\n")
    } else {
        String::new()
    };
    format!("{head}{}\n{}", out, meta)
}

/// 列出目录顶层内容，供模型挑选具体文件再读。
/// 避免"传了目录就直接失败"浪费一轮往返。目录在前、文件名排序，稳定好读。
fn list_dir_contents(path: &Path) -> String {
    let mut entries: Vec<_> = match std::fs::read_dir(path) {
        Ok(rd) => rd.filter_map(|e| e.ok()).collect(),
        Err(e) => return format!("列出目录失败：「{}」：{}", path.display(), e),
    };
    entries.sort_by_key(|e| {
        let is_dir = e.path().is_dir();
        (!is_dir, e.file_name().to_string_lossy().to_lowercase())
    });
    const LIMIT: usize = 200;
    let mut lines: Vec<String> = Vec::new();
    for e in entries.iter().take(LIMIT) {
        let p = e.path();
        let (kind, size) = if p.is_dir() {
            ("目录", String::new())
        } else {
            (
                "文件",
                e.metadata()
                    .map(|m| format!(" {}B", m.len()))
                    .unwrap_or_default(),
            )
        };
        lines.push(format!(
            "- [{}] {}{}",
            kind,
            p.file_name().unwrap_or_default().to_string_lossy(),
            size
        ));
    }
    let more = if entries.len() > LIMIT {
        format!("（仅显示前 {} / 共 {} 项）", LIMIT, entries.len())
    } else {
        String::new()
    };
    format!(
        "「{}」是一个目录，不是文件。其内容如下，请挑选具体文件再用 read_file 读取：\n{}\n{}",
        path.display(),
        lines.join("\n"),
        more
    )
}

fn read_clipboard(_args: &Json) -> String {
    match arboard::Clipboard::new().and_then(|mut c| c.get_text()) {
        Ok(t) if !t.trim().is_empty() => t,
        Ok(_) => "剪贴板为空或非文本".to_string(),
        Err(e) => format!("读取剪贴板失败：{}", e),
    }
}

/// 在工作空间内按文件名模式（glob）列出匹配的文件。
fn glob_files(args: &Json, ctx: &BuiltinCtx) -> String {
    let pattern = args
        .get("pattern")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if pattern.is_empty() {
        return "搜索失败：缺少 pattern 参数（如 \"**/*.rs\"）".to_string();
    }
    let root = match workspace_root(ctx) {
        Some(r) => r,
        None => return "尚未设置工作空间：请在工作空间 Tab 中指定一个目录，之后 glob / search 会以它为根。".to_string(),
    };
    // 相对模式以工作空间为根；绝对路径按原样。统一用 / 做分隔，跨平台兼容 glob crate。
    let full = if Path::new(pattern).is_absolute() {
        pattern.replace('\\', "/")
    } else {
        format!("{}/{}", root.display(), pattern).replace('\\', "/")
    };
    let limit = args
        .get("limit")
        .and_then(|v| v.as_u64())
        .unwrap_or(500)
        .clamp(1, 2000) as usize;

    let mut out: Vec<String> = Vec::new();
    match glob::glob(&full) {
        Ok(paths) => {
            for entry in paths.flatten() {
                if entry.is_file() {
                    let rel = entry
                        .strip_prefix(&root)
                        .unwrap_or(&entry)
                        .to_string_lossy()
                        .replace('\\', "/");
                    out.push(rel);
                }
                if out.len() >= limit {
                    break;
                }
            }
        }
        Err(e) => return format!("搜索失败：glob 模式无效：{}", e),
    }

    if out.is_empty() {
        format!(
            "在工作空间 {} 下没有匹配「{}」的文件。",
            root.display(),
            pattern
        )
    } else {
        out.sort();
        let more = if out.len() >= limit {
            format!("（仅显示前 {} 条）", limit)
        } else {
            String::new()
        };
        format!(
            "匹配到 {} 个文件（工作空间 {}）：\n\
             （下列每条路径都可直接作为 read_file / write_file / edit_file 的 path 参数，\
             不要只取最后一段文件名）\n\n{}\n{}",
            out.len(),
            root.display(),
            out.join("\n"),
            more
        )
    }
}

/// 在工作空间内按正则搜索文件内容，返回匹配行（含相对路径与行号）。
fn search_content(args: &Json, ctx: &BuiltinCtx) -> String {
    let query = args
        .get("query")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if query.is_empty() {
        return "搜索失败：缺少 query 参数（正则表达式，如 \"fn \\\\w+\" 或 \"TODO|Fixme\"）".to_string();
    }
    let root = match workspace_root(ctx) {
        Some(r) => r,
        None => return "尚未设置工作空间：请在工作空间 Tab 中指定一个目录，之后 glob / search 会以它为根。".to_string(),
    };
    let re = match regex::Regex::new(query) {
        Ok(r) => r,
        Err(e) => return format!("搜索失败：正则无效：{}", e),
    };
    let path_filter = args
        .get("path")
        .and_then(|v| v.as_str())
        .unwrap_or("**")
        .replace('\\', "/");
    let max_results = args
        .get("max_results")
        .and_then(|v| v.as_u64())
        .unwrap_or(50)
        .clamp(1, 200) as usize;
    let context = args
        .get("context")
        .and_then(|v| v.as_u64())
        .unwrap_or(0)
        .clamp(0, 5) as usize;

    let mut results: Vec<String> = Vec::new();
    let mut scanned = 0usize;
    let walker = walkdir::WalkDir::new(&root)
        .into_iter()
        .filter_entry(|e| !is_ignored(e.path()));

    'outer: for entry in walker.flatten() {
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        let rel = path
            .strip_prefix(&root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        if !glob_match(&path_filter, &rel) {
            continue;
        }
        let meta = match std::fs::metadata(path) {
            Ok(m) => m,
            Err(_) => continue,
        };
        // 跳过大文件与二进制（先看前 8KB 有没有 NUL 字节）
        if meta.len() > 5 * 1024 * 1024 || looks_binary(path) {
            continue;
        }
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(_) => continue,
        };
        scanned += 1;
        let lines: Vec<&str> = text.lines().collect();
        for (i, line) in lines.iter().enumerate() {
            if re.is_match(line) {
                let start = i.saturating_sub(context);
                let end = (i + context).min(lines.len() - 1);
                for j in start..=end {
                    let marker = if j == i { ">" } else { " " };
                    results.push(format!("{} {}:{}: {}", marker, rel, j + 1, lines[j].trim()));
                }
                if results.len() >= max_results {
                    break 'outer;
                }
            }
        }
    }

    if results.is_empty() {
        format!(
            "在工作空间 {} 内没有匹配「{}」的内容（已扫描 {} 个文件）。",
            root.display(),
            query,
            scanned
        )
    } else {
        format!(
            "匹配到 {} 处（工作空间 {}，已扫描 {} 个文件）：\n{}\n（格式：> 命中行 / 其余为上下文；路径相对工作空间）",
            results.len(),
            root.display(),
            scanned,
            results.join("\n")
        )
    }
}

/// glob 模式是否匹配某个相对路径（统一用 / 分隔）。
fn glob_match(pattern: &str, target: &str) -> bool {
    glob::Pattern::new(pattern)
        .map(|p| p.matches(target))
        .unwrap_or(false)
}

/// 遍历时跳过的目录名（大仓库 / 依赖 / 版本控制 / 编辑器缓存等）。
fn is_ignored(p: &Path) -> bool {
    p.components().any(|c| {
        matches!(
            c.as_os_str().to_string_lossy().as_ref(),
            ".git" | "node_modules" | "target" | "dist" | ".codebuddy" | ".idea"
                | ".vscode" | "build" | "__pycache__" | ".next"
        )
    })
}

/// 用文件头 8KB 是否含 NUL 字节来粗略判断是不是二进制（避免把图片/视频当文本塞给模型）。
fn looks_binary(path: &Path) -> bool {
    match std::fs::read(path) {
        Ok(b) => b.iter().take(8192).any(|&x| x == 0),
        Err(_) => false,
    }
}

/// 生成「当前激活工作空间」的有界文件树快照（主动索引注入用，见 docs/文件读写工具模块设计.md §6.6）。
///
/// 返回 `None` 表示未设置 / 路径无效（调用方不注入）。
/// 规则与 `search_content` 对齐：跳过 `is_ignored` 的大目录；按 `max_depth` 限制深度、
/// `max_entries` 限制条目数，避免大仓库撑爆上下文。每次调用按**当前**激活工作空间实时生成，
/// 因此切了工作空间后，下一句话注入的就是新工作空间的结构——模型不会再沿用上一个工作空间的旧认知。
/// 当前工作空间的「一行说明」，供 system 提示**常驻**注入。
///
/// 与 `workspace_index`（有界文件树快照）的分工：快照内容长，所以做成可开关；
/// 这一行几乎不耗 token，却能让模型回答「当前在哪个工作空间 / 工作目录是什么」
/// —— 否则它没有任何渠道获知，只能答"无法获取"。
pub fn current_workspace_line(cfg: &AppConfig) -> String {
    match active_workspace_path(cfg) {
        Some(p) => {
            let name = cfg
                .active_workspace
                .as_deref()
                .and_then(|id| cfg.workspaces.iter().find(|w| w.id == id))
                .map(|w| w.name.trim())
                .filter(|n| !n.is_empty())
                .unwrap_or("工作空间");
            format!("当前工作空间：{}（{}）", name, p)
        }
        None => {
            "当前工作空间：未设置（glob / search_content 会提示先在「工作空间」Tab 指定一个目录）"
                .to_string()
        }
    }
}

pub fn workspace_index(cfg: &AppConfig, max_entries: usize, max_depth: usize) -> Option<String> {
    let root = active_workspace_path(cfg)?;
    let root = root.trim();
    if root.is_empty() {
        return None;
    }
    let root_path = Path::new(root);
    if !root_path.is_dir() {
        return None;
    }

    let mut lines: Vec<String> = Vec::new();
    let mut count = 0usize;
    let mut truncated = false;

    // 深度优先：每个目录内部「目录在前、再按名称排序」，拼成一棵可读的目录树。
    let mut stack: Vec<(PathBuf, usize)> = vec![(root_path.to_path_buf(), 0)];
    while let Some((path, depth)) = stack.pop() {
        if truncated {
            break;
        }
        if depth > max_depth {
            continue;
        }
        let mut entries: Vec<_> = match std::fs::read_dir(&path) {
            Ok(rd) => rd.filter_map(|e| e.ok()).collect(),
            Err(_) => continue,
        };
        entries.sort_by_key(|e| {
            let is_dir = e.path().is_dir();
            (!is_dir, e.file_name().to_string_lossy().to_lowercase())
        });
        for e in entries {
            let p = e.path();
            if is_ignored(&p) {
                continue;
            }
            let name = e.file_name().to_string_lossy().to_string();
            let indent = "  ".repeat(depth);
            if p.is_dir() {
                lines.push(format!("{}{}/", indent, name));
                count += 1;
                if count >= max_entries {
                    truncated = true;
                    break;
                }
                stack.push((p, depth + 1));
            } else {
                lines.push(format!("{}{}", indent, name));
                count += 1;
                if count >= max_entries {
                    truncated = true;
                    break;
                }
            }
        }
    }

    let mut out = format!("工作空间根目录：{}\n", root_path.display());
    if lines.is_empty() {
        out.push_str("（空目录或无法读取）");
    } else {
        out.push_str(&format!(
            "以下为当前工作空间的目录结构快照（深度 ≤ {}、最多 {} 项，已自动跳过 .git / node_modules / target / dist 等大目录）：\n",
            max_depth, max_entries
        ));
        out.push_str(&lines.join("\n"));
        if truncated {
            out.push_str(&format!(
                "\n（已超出 {} 项上限，剩余条目省略；可用 glob / search_content 进一步定位）",
                max_entries
            ));
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 宽容数字解析（§13.15）：int / float / 数字字符串都必须收——
    /// 只认 as_u64 时模型发 200.0 会静默回落默认值，分页全部返回第一页（真机踩过）
    #[test]
    fn arg_usize_accepts_int_float_and_string() {
        let int = serde_json::json!({ "n": 200 });
        let float = serde_json::json!({ "n": 200.0 });
        let float_frac = serde_json::json!({ "n": 401.4 });
        let string = serde_json::json!({ "n": "401" });
        assert_eq!(arg_usize(&int, "n"), Some(200));
        assert_eq!(arg_usize(&float, "n"), Some(200));
        assert_eq!(arg_usize(&float_frac, "n"), Some(401));
        assert_eq!(arg_usize(&string, "n"), Some(401));
        assert_eq!(arg_usize(&serde_json::json!({}), "n"), None);
        assert_eq!(arg_usize(&serde_json::json!({ "n": "abc" }), "n"), None);
        // 负数浮点夹到 0（调用方还有 .max(1) 兜底）
        assert_eq!(arg_usize(&serde_json::json!({ "n": -3.0 }), "n"), Some(0));
    }
}

#[cfg(test)]
mod read_range_tests {
    use super::*;

    /// 别名换算（§16.7）：start_line/end_line（字符串数字）→ offset/limit；
    /// 未知参数名回落默认；limit 优先于 end_line
    #[test]
    fn parse_read_range_accepts_aliases() {
        // 真机事故形态：字符串数字 + start_line/end_line
        let a = serde_json::json!({"path": "x.html", "start_line": "200", "end_line": "250"});
        assert_eq!(parse_read_range(&a), (200, 51));
        let b = serde_json::json!({"start_line": 640, "end_line": 739});
        assert_eq!(parse_read_range(&b), (640, 100));
        // 正规参数不受影响
        assert_eq!(parse_read_range(&serde_json::json!({"offset": 5})), (5, 200));
        assert_eq!(parse_read_range(&serde_json::json!({"offset": 3, "limit": 20})), (3, 20));
        // end_line 单独用（从头到该行）
        assert_eq!(parse_read_range(&serde_json::json!({"end_line": 30})), (1, 30));
        // 未知参数名 → 默认（旧版就是这里静默回落导致同页）
        assert_eq!(parse_read_range(&serde_json::json!({"whatever": "1"})), (1, 200));
        // end_line 换算上限 500 裁剪
        let big = serde_json::json!({"start_line": 1, "end_line": 900});
        assert_eq!(parse_read_range(&big).1, 500);
    }
}

#[cfg(test)]
mod path_boundary_tests {
    use super::*;

    fn tmp_ws(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "quickai-test-ws-{}-{}",
            tag,
            crate::store::now_ms()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Windows verbatim 前缀（canonicalize 的 \\?\）曾经让**所有**绝对路径
    /// 都被误判越界——read 结果里显示的绝对路径被模型照抄给 edit 即触发。
    /// 这条是 §16.10 的回归测试。
    #[test]
    fn absolute_path_inside_workspace_is_accepted() {
        let ws = tmp_ws("abs-inside");
        let sub = ws.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        // canonicalize 产生（Windows 上）带 \\?\ 前缀的 root——与被测函数同源
        let rel = format!("{}", sub.display()).replace('\\', "/");
        let r = resolve_within(&ws, &rel);
        assert!(r.is_ok(), "工作空间内的绝对路径不应被判越界：{:?}", r.err());
        std::fs::remove_dir_all(&ws).ok();
    }

    /// 工作空间外的绝对路径必须仍然拒绝（护栏不能被放松）
    #[test]
    fn absolute_path_outside_workspace_is_rejected() {
        let ws = tmp_ws("abs-outside");
        let outside = if cfg!(windows) { r"C:\Windows\notepad.exe" } else { "/etc/hosts" };
        let r = resolve_within(&ws, outside);
        assert!(r.is_err(), "工作空间外的绝对路径必须拒绝");
        std::fs::remove_dir_all(&ws).ok();
    }

    /// Windows 大小写不敏感：D:\ai\rwkv 与 D:\AI\RWKV 是同一个目录
    #[test]
    fn case_insensitive_on_windows() {
        if !cfg!(windows) {
            return;
        }
        let ws = tmp_ws("case");
        let lower = ws.to_string_lossy().to_lowercase().replace('\\', "/");
        if lower == ws.to_string_lossy().to_lowercase().replace('\\', "/") {
            // 路径本来就没有大写字母，测不出大小写差异
            std::fs::remove_dir_all(&ws).ok();
            return;
        }
        let r = resolve_within(&ws, &lower);
        assert!(r.is_ok(), "大小写不同的同目录不应误判越界：{:?}", r.err());
        std::fs::remove_dir_all(&ws).ok();
    }

    /// `..` 逃逸仍然被拦
    #[test]
    fn dotdot_escape_still_rejected() {
        let ws = tmp_ws("dotdot");
        let r = resolve_within(&ws, "../../etc");
        assert!(r.is_err());
        std::fs::remove_dir_all(&ws).ok();
    }
}

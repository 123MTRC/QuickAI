//! 用户内容库（对话 / 技能 / 提示词 / 未来的知识库）的 SQLite 存储。
//!
//! ## 为什么这些不用 JSON
//! JSON 是**整份读写**模型：改一条也要反序列化全文件 → 全量进内存 → 整体序列化 → 整份写回，
//! 成本是 O(全部数据)，跟改动多大无关。数据量一大就暴露出：写放大、内存峰值数倍于文件、
//! 列表页被迫读全文（技能列表只要 trigger/name/desc，却得把 refs 全文读进来）、
//! 损坏粒度是整库、无法增量更新。而这些内容将来要沉淀为**知识库**，需要检索（FTS5）与聚合，
//! 那是数据库的领域 —— 先做文件层再推翻等于同一件事做两遍。
//!
//! ## 为什么 config.json 不进来
//! 它是**设置**而非内容：体积小、每次启动都要读、改动频繁、用户可能想手改。JSON 对它正合适。
//! 所以配置留在 `app_data_dir/config.json`，对话库在 `<data_dir>/conversations.db`。
//!
//! ## 这个库里到底装了什么（**别被旧注释误导**）
//! 只有一张业务表：`conversations`。原因是技能与提示词最终选型为**按条目分文件**
//! （`skills/<触发名>/SKILL.md` + `refs/`、`prompts/<名称>.md`，见 `library.rs`）——
//! 它们是人要编辑的文本，分文件才能单条 diff、单条备份、不进整份 JSON 的内存。
//! 于是"一个库 vs 三个库"这个问题不复存在：**搬目录时依然只需搬一个 conversations.db**，
//! 外加两个普通文件夹；一个连接、一套事务、一次备份的好处照样拿到。
//! 将来的知识库表若真要落地，也应是这里的新表——跨表检索只有同库才可能。

use rusqlite::Connection;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, OnceLock};
use tauri::{AppHandle, Manager};

use crate::config::{AppConfig, home_override, log_line};

/// 建表语句。全部用 IF NOT EXISTS，可重复执行；结构变更走 `user_version` 迁移。
const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS conversations (
  id            TEXT PRIMARY KEY,
  title         TEXT NOT NULL DEFAULT '',
  system_prompt TEXT NOT NULL DEFAULT '',
  body          TEXT NOT NULL,
  created_at    INTEGER NOT NULL,
  updated_at    INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_conv_updated ON conversations(updated_at DESC);

-- 技能库 / 提示词库不在这里：它们是「按条目分文件」存的（skills/<触发名>/SKILL.md + refs/、
-- prompts/<名称>.md），见 library.rs。SQLite 只装对话（将来沉淀为知识库需要检索）。

"#;

// ---------------------------------------------------------------------------
// 检索：为什么这里没有用 FTS5
//
// 试过 FTS5 + `tokenize='trigram'`，实测**对中文完全无效**：
//   索引是满的（docsize 有数据），MATCH 'turns' 能命中 4 条，
//   但 MATCH '查询一下有关电影'、'你好' 一律返回 0 条——
//   trigram 只把 ASCII 字符当词元，中文被当分隔符整体丢弃。
// 换 unicode61 也不行：中文整句会被合并成一个 token，搜词搜不到。
// 真正可用的方案是自己做 CJK 二元组（bigram）再交给 unicode61，
// 但那要额外存一份派生文本（约 2 倍体积）。
// 权衡下来：这是**本地**应用，对话条数与体积有限，
// `LIKE '%词%'` 全表扫描是毫秒级，且天然支持中文与单字查询，正确性最高。
// 因此检索直接走 LIKE，多词按 AND 叠加，命中后解码 turns 取干净片段。
// ---------------------------------------------------------------------------

/// 当前 schema 版本。结构变更时在这里加一步迁移，不要直接改 SCHEMA 里的字段定义。
const SCHEMA_VERSION: u32 = 1;

/// 数据根目录：用户可在设置里改（比如搬到 D 盘），`None` 表示用 Tauri 的 `app_data_dir`。
///
/// 注意：`config.json` **永远留在 `app_data_dir`**，不受这里影响 —— 它是设置，不跟内容走。
pub fn data_dir(app: &AppHandle, cfg: &AppConfig) -> PathBuf {
    // 便携版：环境变量优先级最高（启动脚本 set QUICKAI_HOME=%~dp0data）
    if let Some(dir) = home_override() {
        return dir;
    }
    let fallback = || {
        app.path()
            .app_data_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
    };
    let Some(want) = cfg.data_dir.as_deref().map(|s| s.trim()).filter(|s| !s.is_empty()) else {
        return fallback();
    };
    let dir = PathBuf::from(want);
    // 目录不存在/不可用时回退默认目录：绝不能因为配置写错就让应用起不来
    if dir.is_dir() {
        dir
    } else {
        log_line(
            app,
            &format!("数据目录不可用，回退默认目录：{:?}", dir),
        );
        fallback()
    }
}

pub fn db_path(app: &AppHandle, cfg: &AppConfig) -> PathBuf {
    // 文件名要说明装的是什么：这是对话库，就叫 conversations.db，不叫泛泛的 data.db
    data_dir(app, cfg).join("conversations.db")
}

/// 全局唯一的数据库连接：启动时 `init` 一次，之后复用（不必每次保存都重新打开）。
static DB: OnceLock<Mutex<Connection>> = OnceLock::new();

/// 取连接。未初始化时返回错误，由调用方决定回退方式（启动流程应当记日志而不是崩溃）。
pub fn conn() -> Result<MutexGuard<'static, Connection>, String> {
    DB.get()
        .ok_or_else(|| "数据库尚未初始化".to_string())
        .and_then(|m| m.lock().map_err(|e| format!("数据库锁不可用：{}", e)))
}

/// 打开数据库。必须在任何读写之前调用一次（在 setup 里）。重复调用不会覆盖已有连接。
pub fn init(app: &AppHandle, cfg: &AppConfig) -> Result<(), String> {
    let c = open(app, cfg)?;
    let _ = DB.set(Mutex::new(c));
    Ok(())
}

/// 把 WAL 落回主库并截断。
///
/// 平时靠 SQLite 自动 checkpoint，但长会话会一直往 `-wal` 里堆（实测过 7MB 未落盘）。
/// 不落盘不影响正确性（重启会回放），但备份/迁移时很容易只拷主库、漏掉未落盘的提交。
/// 因此在退出前显式做一次。
pub fn checkpoint() {
    if let Ok(c) = conn() {
        let _ = c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    }
}

/// 切换到另一个数据目录：先把旧库的 WAL 落盘，再换掉连接。
/// 调用方负责在此之前把文件搬过去（见 `move_db_files`）。
pub fn reopen(app: &AppHandle, cfg: &AppConfig) -> Result<(), String> {
    let new_c = open(app, cfg)?;
    let m = DB.get().ok_or_else(|| "数据库尚未初始化".to_string())?;
    let mut g = m.lock().map_err(|e| format!("数据库锁不可用：{}", e))?;
    // 未 checkpoint 的提交还留在 -wal 里，先写回主库并截断，再换连接
    let _ = g.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    *g = new_c;
    log_line(app, &format!("db: 已切换到 {:?}", db_path(app, cfg)));
    Ok(())
}

/// 把 conversations.db（连同 -wal / -shm）搬到新位置。目标已存在同名文件时不覆盖，直接报错。
/// 跨盘（不同卷）时 `rename` 会失败，退化为「复制 + 删除」。
pub fn move_db_files(from: &std::path::Path, to: &std::path::Path) -> Result<(), String> {
    for suffix in ["", "-wal", "-shm"] {
        let f = std::path::PathBuf::from(format!("{}{}", from.display(), suffix));
        let t = std::path::PathBuf::from(format!("{}{}", to.display(), suffix));
        if !f.exists() {
            continue;
        }
        if t.exists() {
            return Err(format!("目标位置已存在 {}，未覆盖", t.display()));
        }
        if std::fs::rename(&f, &t).is_err() {
            std::fs::copy(&f, &t).map_err(|e| format!("复制 {} 失败：{}", f.display(), e))?;
            let _ = std::fs::remove_file(&f);
        }
    }
    Ok(())
}



/// 打开（必要时创建）数据库并确保 schema 就位。
///
/// - 目录自动创建；打不开时返回错误，由调用方决定是否回退（启动流程应当回退而不是崩溃）。
/// - 开 WAL：读写不互相阻塞，且崩溃后能用 `-wal` 恢复未 checkpoint 的提交。
pub fn open(app: &AppHandle, cfg: &AppConfig) -> Result<Connection, String> {
    let path = db_path(app, cfg);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("创建数据目录失败：{}", e))?;
    }
    // 兼容早期名字 data.db（本库只装对话，改名更贴切）：见到就就地改名，用户数据不能丢
    if !path.exists() {
        for suffix in ["", "-wal", "-shm"] {
            let old = path.with_file_name(format!("data.db{}", suffix));
            if old.exists() {
                let new = path.with_file_name(format!("conversations.db{}", suffix));
                let _ = std::fs::rename(&old, &new);
            }
        }
    }
    let conn = Connection::open(&path).map_err(|e| format!("打开数据库失败：{}", e))?;
    setup(&conn).map_err(|e| format!("初始化数据库失败：{}", e))?;
    log_line(app, &format!("db: 已打开 {:?}", path));
    Ok(conn)
}

fn setup(conn: &Connection) -> rusqlite::Result<()> {
    // WAL：读写并发 + 崩溃可恢复；NORMAL 同步在 WAL 下已足够安全且快很多
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.execute_batch(SCHEMA)?;
    // 清理早期建过、现已弃用的 FTS 表（检索改走 LIKE，见本文件顶部说明）。
    // 留着只会白白占空间（它额外存了一份正文）。
    let _ = conn.execute_batch("DROP TABLE IF EXISTS conversations_fts;");

    let v: u32 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap_or(0);
    if v < SCHEMA_VERSION {
        migrate(conn, v)?;
        conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    }
    Ok(())
}

/// 结构迁移：按 `from` 版本逐级升级。当前从 0 建表即可（SCHEMA 已含全部表），
/// 将来加字段/加表时在这里追加 `if from < N { ... }`。
fn migrate(_conn: &Connection, from: u32) -> rusqlite::Result<()> {
    if from == 0 {
        // 首版：表已由 SCHEMA 建好，无需额外动作
    }
    Ok(())
}

/// 检索命中：对话 id / 标题 / 命中片段 / 更新时间。
///
/// `id` 必须返回给模型：命中之后它要靠这个 id 调 `read_conversation` 取全文。
/// 早期版本为了消除"未使用字段"把 id 去掉了，结果模型拿到命中却无法进一步取全文，
/// 只能看到片段，于是回答"历史里没有留下全文"——那是**缺能力**，不是缺记录。
pub struct SearchHit {
    pub id: String,
    pub title: String,
    pub snippet: String,
    pub updated_at: i64,
    /// 这条对话里有没有图片/视频产出。**只用于标注**（让模型一眼看出值不值得深挖），
    /// 不参与检索条件 —— 媒体不是文字，混进 LIKE 只会干扰。
    pub has_media: bool,
}

/// 单条命中的片段上限（字符）。给整条轮次文本比给 ±40 字的窗口有用得多。
const SNIPPET_CHARS: usize = 800;

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push('…');
    out
}

/// 把查询串切成检索词：按空白分。多词之间是 **AND**（都要出现），
/// 因为"查一下那部电影"这类意图下，词越多越该收窄而不是放宽。
fn terms_of(query: &str) -> Vec<String> {
    query
        .split_whitespace()
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect()
}

/// body（turns JSON）里有没有图片/视频产出。
///
/// 只用于给检索命中**打标记**（模型一眼能看出"这条值得点进去看"），
/// 不参与匹配 —— 媒体不是文字，混进 LIKE 只会干扰。
fn body_has_media(body: &str) -> bool {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(body) else {
        return false;
    };
    let Some(turns) = v.get("turns").and_then(|x| x.as_array()) else {
        return false;
    };
    turns.iter().any(|t| {
        t.get("outs")
            .and_then(|o| o.as_array())
            .map(|outs| {
                outs.iter()
                    .any(|o| o.get("media").map(|m| !m.is_null()).unwrap_or(false))
            })
            .unwrap_or(false)
    })
}

/// 从 body（turns 的 JSON）取出参与检索的文本：每轮的用户输入 + 文本产出。
/// 过程步骤与媒体不参与——要么太碎，要么不是文字。
fn texts_of_body(body: &str) -> Vec<String> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(body) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let Some(turns) = v.get("turns").and_then(|x| x.as_array()) else {
        return out;
    };
    for t in turns {
        if let Some(s) = t
            .get("user")
            .and_then(|u| u.get("text"))
            .and_then(|x| x.as_str())
        {
            if !s.trim().is_empty() {
                out.push(s.to_string());
            }
        }
        if let Some(outs) = t.get("outs").and_then(|x| x.as_array()) {
            for o in outs {
                if o.get("kind").and_then(|x| x.as_str()) != Some("text") {
                    continue;
                }
                if let Some(s) = o.get("text").and_then(|x| x.as_str()) {
                    if !s.trim().is_empty() {
                        out.push(s.to_string());
                    }
                }
            }
        }
    }
    out
}

/// 一条工具调用记录（扁平结构，供按需查看与导出使用）
pub struct StepRow {
    pub turn_id: String,
    /// 所属轮次的模式：决定"谁发起的"——chat=模型自主调用，image/video=手动生成。
    /// 这是 UI 折叠栏标记用的同一口径（见 ChatView 的 `t.mode === 'chat'`），
    /// 与 `source`（哪条链路产生的记录）**不是一回事**，别混用。
    pub turn_mode: String,
    pub name: String,
    /// agent（工具级链路）| manual（生图/生视频链路）
    pub source: String,
    pub phase: String,
    pub ms: Option<u64>,
    pub args: Option<String>,
    pub result: Option<String>,
    pub error: Option<String>,
}

/// 取一条对话的**工具调用记录**。
///
/// 关键：调用记录**不进全文检索**。工具名高度重复（`generate_image` 全库一个样），
/// 混进检索只会淹没结果、挤占片段预算；但按对话按需拉取时它非常有用。
/// 这是"说过什么"与"做过什么"两条独立通道中的后者。
pub fn conversation_steps(
    c: &Connection,
    id: &str,
) -> Result<Option<(String, Vec<StepRow>)>, String> {
    let row = c.query_row(
        "SELECT title, body FROM conversations WHERE id = ?1",
        [id],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
    );
    let (title, body) = match row {
        Ok(v) => v,
        Err(rusqlite::Error::QueryReturnedNoRows) => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    Ok(Some((title, steps_of_body(&body))))
}

/// 从 body 里取出工具调用记录。
///
/// **不是"只留 done"**：入参只写在 `start` 上（手动生图链路的 done 甚至 args=null），
/// 只留 done 会把"当时传了什么参数"全丢掉。正确做法是 `start`+`done` 配对合并
/// （见 `store::merge_steps`）——入参取 start、结果取 done，既不丢也不重复。
fn steps_of_body(body: &str) -> Vec<StepRow> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(body) else {
        return Vec::new();
    };
    let Some(turns) = v.get("turns").and_then(|x| x.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for t in turns {
        let turn_id = t
            .get("id")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        let turn_mode = t
            .get("mode")
            .and_then(|x| x.as_str())
            .unwrap_or("chat")
            .to_string();
        let Some(raw) = t
            .get("process")
            .and_then(|p| p.get("steps"))
            .and_then(|x| x.as_array())
        else {
            continue;
        };
        let steps: Vec<crate::store::Step> = raw
            .iter()
            .filter_map(|s| serde_json::from_value::<crate::store::Step>(s.clone()).ok())
            .collect();
        for s in crate::store::merge_steps(&steps) {
            let args = s.args.map(|a| match a {
                serde_json::Value::String(x) => x,
                other => other.to_string(),
            });
            out.push(StepRow {
                turn_id: turn_id.clone(),
                turn_mode: turn_mode.clone(),
                name: s.name,
                source: s.source,
                phase: s.phase,
                ms: s.ms,
                args,
                result: s.result,
                error: s.error,
            });
        }
    }
    out
}

/// 在历史对话里按关键词检索。
///
/// - 走 `LIKE '%词%'` 子串匹配，不用 FTS5：见本文件顶部「为什么这里没有用 FTS5」；
/// - `exclude` 排除某条会话；`only` **只要**某条会话。两者都由调用方按检索范围给出
///   （`current` → only=当前；`others` → exclude=当前；`all` → 都留空）；
/// - `since_ms` / `until_ms` 按 `updated_at` 过滤（毫秒时间戳，传 None 表示不限）。
///   **时间在 SQL 层过滤**而不是捞回来再筛：否则 `LIMIT` 会先截断，
///   真正落在范围内的记录可能压根没被捞出来。
/// - 命中后**解码 turns 取干净片段**，而不是直接截 JSON 原文，
///   免得把一堆转义与字段名喂给模型。
pub fn search_conversations(
    c: &Connection,
    query: &str,
    limit: usize,
    exclude: Option<&str>,
    only: Option<&str>,
    since_ms: Option<i64>,
    until_ms: Option<i64>,
) -> Result<Vec<SearchHit>, String> {
    let q = query.trim();
    if q.is_empty() {
        return Ok(Vec::new());
    }
    let terms = terms_of(q);
    let ex = exclude.unwrap_or("");
    let on = only.unwrap_or("");
    let lim = limit.max(1);

    // 先按 AND 找（都要出现，最贴近"找那一件事"）；
    // 一个都没找到且是多词查询时，退化为 OR（放宽到"任一命中"），
    // 否则模型给了几个词但顺序/写法不同就会一无所获。
    let mut rows = like_query(c, &terms, ex, on, lim, "AND", since_ms, until_ms)?;
    if rows.is_empty() && terms.len() > 1 {
        rows = like_query(c, &terms, ex, on, lim, "OR", since_ms, until_ms)?;
    }

    let mut out = Vec::new();
    for (id, title, body, updated_at) in rows {
        // 命中哪一轮就把**那一轮的完整文本**给出去（截断到预算），
        // 比"命中位置前后各 40 字"有用得多——模型经常需要的是整段原话。
        let mut snippet = String::new();
        for text in texts_of_body(&body) {
            let lower = text.to_lowercase();
            if terms.iter().any(|t| lower.contains(&t.to_lowercase())) {
                snippet = truncate_chars(&text, SNIPPET_CHARS);
                break;
            }
        }
        if snippet.is_empty() {
            // 命中在标题或 JSON 结构本身：退化为取第一轮文本
            snippet = truncate_chars(
                &texts_of_body(&body).first().cloned().unwrap_or_default(),
                SNIPPET_CHARS,
            );
        }
        out.push(SearchHit {
            id,
            title,
            snippet,
            updated_at,
            has_media: body_has_media(&body),
        });
    }
    Ok(out)
}

/// 取一条对话的**全文**（所有轮次的用户输入与文本产出，按时间顺序）。
///
/// 与检索配套：先 `search_conversations` 拿到 id，再用它取全文。
/// 这是「先检索定位、再按需读取」的两步模式（同 grep 之后读文件），
/// 而不是让检索一次性把所有命中全文都塞进上下文。
pub fn conversation_text(c: &Connection, id: &str) -> Result<Option<(String, Vec<String>)>, String> {
    let row = c.query_row(
        "SELECT title, body FROM conversations WHERE id = ?1",
        [id],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
    );
    let (title, body) = match row {
        Ok(v) => v,
        Err(rusqlite::Error::QueryReturnedNoRows) => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    // 返回**逐条**文本而不是拼好的整串：调用方要按 offset 分段给模型，
    // 长对话一次全给会撑爆上下文，也会再次导致"看不到全文"。
    Ok(Some((title, texts_of_body(&body))))
}

/// 用 LIKE 捞候选。`joiner` 是多个词之间的连接（AND / OR）。
/// ?1 是 exclude，?2 是 only（空串＝不限），检索词从 ?3 开始，时间范围拼在最后。
#[allow(clippy::too_many_arguments)]
fn like_query(
    c: &Connection,
    terms: &[String],
    exclude: &str,
    only: &str,
    limit: usize,
    joiner: &str,
    since_ms: Option<i64>,
    until_ms: Option<i64>,
) -> Result<Vec<(String, String, String, i64)>, String> {
    let mut conds = String::new();
    for i in 0..terms.len() {
        if i > 0 {
            conds.push_str(&format!(" {} ", joiner));
        }
        conds.push_str(&format!(
            "(title LIKE ?{} OR body LIKE ?{})",
            i + 3,
            i + 3
        ));
    }
    // only 为空时这条 AND 不拼，参数照样占位（无害）
    let only_cond = if only.is_empty() {
        String::new()
    } else {
        " AND id = ?2".to_string()
    };
    let mut params: Vec<String> = vec![exclude.to_string(), only.to_string()];
    for t in terms {
        params.push(format!("%{}%", t));
    }
    // 时间范围：参数索引顺延到最后（在检索词之后），避免改动上面那些 ?N
    let mut time_cond = String::new();
    if let Some(v) = since_ms {
        params.push(v.to_string());
        time_cond.push_str(&format!(" AND updated_at >= ?{}", params.len()));
    }
    if let Some(v) = until_ms {
        params.push(v.to_string());
        time_cond.push_str(&format!(" AND updated_at <= ?{}", params.len()));
    }
    let sql = format!(
        "SELECT id, title, body, updated_at FROM conversations \
         WHERE id <> ?1{} AND ({}){} ORDER BY updated_at DESC LIMIT {}",
        only_cond, conds, time_cond, limit
    );
    let mut st = c.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = st
        .query_map(rusqlite::params_from_iter(params.iter()), |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })
        .map_err(|e| e.to_string())?;
    Ok(rows.filter_map(|r| r.ok()).collect())
}





// ---------------------------------------------------------------------------
// 常驻记忆（阶段 3，方案 §12.1）：独立 memory.db——对话是源（丢了不可逆），
// 记忆是派生（可重建），两者分库是阶段 0.5「源 / 派生分开」的落地。
// 表结构按《上下文记忆调研与Agent记忆方案.md》3.1 原文八列；
// v1：importance 参与注入排序，scope 恒 'global'（留扩展），accessed_at 命中即刷新。
// ---------------------------------------------------------------------------

static MEM_DB: OnceLock<Mutex<Connection>> = OnceLock::new();

const MEM_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS memories (
  id              INTEGER PRIMARY KEY AUTOINCREMENT,
  fact            TEXT NOT NULL,
  source_conv_id  TEXT NOT NULL DEFAULT '',
  scope           TEXT NOT NULL DEFAULT 'global',
  created_at      INTEGER NOT NULL,
  updated_at      INTEGER NOT NULL,
  importance      INTEGER NOT NULL DEFAULT 3,
  accessed_at     INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_mem_importance ON memories(importance DESC, updated_at DESC);
"#;

/// 打开记忆库（与主库同一初始化时机：setup 里调用一次）。
pub fn mem_init(app: &AppHandle, cfg: &AppConfig) -> Result<(), String> {
    let dir = data_dir(app, cfg);
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建数据目录失败：{}", e))?;
    let c = Connection::open(dir.join("memory.db")).map_err(|e| format!("打开 memory.db 失败：{}", e))?;
    c.execute_batch("PRAGMA journal_mode=WAL;").map_err(|e| e.to_string())?;
    c.execute_batch(MEM_SCHEMA).map_err(|e| format!("记忆表初始化失败：{}", e))?;
    let _ = MEM_DB.set(Mutex::new(c));
    Ok(())
}

fn mem_conn() -> Result<MutexGuard<'static, Connection>, String> {
    MEM_DB
        .get()
        .ok_or_else(|| "记忆库尚未初始化".to_string())
        .and_then(|m| m.lock().map_err(|e| format!("记忆库锁不可用：{}", e)))
}

/// 一条记忆（设置页与注入共用）。source_conv_id 只作追溯，不强引用。
#[derive(Debug, Clone, serde::Serialize)]
pub struct MemoryRow {
    pub id: i64,
    pub fact: String,
    pub source_conv_id: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub importance: i64,
}

/// 新增一条记忆。返回 (id, 是否新插入)——fact 精确重复时不插入（回喂已存在的那条 id）。
pub fn memory_insert(fact: &str, source_conv_id: &str) -> Result<(i64, bool), String> {
    let c = mem_conn()?;
    let now = crate::store::now_ms();
    // 精确去重：同文重复记忆没有信息量，还会在注入里挤占预算
    let dup: Option<i64> = c
        .query_row(
            "SELECT id FROM memories WHERE fact = ?1",
            rusqlite::params![fact],
            |r| r.get(0),
        )
        .map(Some)
        .or_else(|e| if e == rusqlite::Error::QueryReturnedNoRows { Ok(None) } else { Err(e) })
        .map_err(|e| e.to_string())?;
    if let Some(id) = dup {
        return Ok((id, false));
    }
    c.execute(
        "INSERT INTO memories (fact, source_conv_id, created_at, updated_at, accessed_at)
         VALUES (?1, ?2, ?3, ?3, ?3)",
        rusqlite::params![fact, source_conv_id, now],
    )
    .map_err(|e| e.to_string())?;
    Ok((c.last_insert_rowid(), true))
}

/// 检索 / 列出记忆：query 为空按更新时间倒序，非空按 LIKE 多词 AND；
/// 命中的条目刷新 accessed_at（未来按「常用度」排序的依据）。
pub fn memory_search(query: &str, limit: usize) -> Result<Vec<MemoryRow>, String> {
    let c = mem_conn()?;
    let now = crate::store::now_ms();
    let (sql, params): (String, Vec<Box<dyn rusqlite::ToSql>>) = if query.trim().is_empty() {
        (
            "SELECT id, fact, source_conv_id, created_at, updated_at, importance
             FROM memories ORDER BY updated_at DESC LIMIT ?1"
                .to_string(),
            vec![Box::new(limit as i64)],
        )
    } else {
        // 多词 AND（与对话检索同一套思路：先精准，落空由调用方决定要不要放宽）
        let words: Vec<String> = query
            .split_whitespace()
            .map(|w| format!("%{}%", w))
            .collect();
        let mut sql = String::from(
            "SELECT id, fact, source_conv_id, created_at, updated_at, importance
             FROM memories WHERE ",
        );
        sql.push_str(&vec!["fact LIKE ?".to_string(); words.len()].join(" AND "));
        sql.push_str(" ORDER BY importance DESC, updated_at DESC LIMIT ?");
        let mut params: Vec<Box<dyn rusqlite::ToSql>> =
            words.into_iter().map(|w| Box::new(w) as Box<dyn rusqlite::ToSql>).collect();
        params.push(Box::new(limit as i64));
        (sql, params)
    };
    let mut stmt = c.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(params.iter().map(|p| p.as_ref())), |r| {
            Ok(MemoryRow {
                id: r.get(0)?,
                fact: r.get(1)?,
                source_conv_id: r.get(2)?,
                created_at: r.get(3)?,
                updated_at: r.get(4)?,
                importance: r.get(5)?,
            })
        })
        .map_err(|e| e.to_string())?;
    let out: Vec<MemoryRow> = rows.filter_map(|r| r.ok()).collect();
    if !out.is_empty() {
        let ids: Vec<String> = out.iter().map(|m| m.id.to_string()).collect();
        let _ = c.execute(
            &format!("UPDATE memories SET accessed_at = ?1 WHERE id IN ({})", ids.join(",")),
            rusqlite::params![now],
        );
    }
    Ok(out)
}

/// 注入用的头部记忆：importance 降序、updated_at 降序，取前 n 条的 fact。
pub fn memory_top_facts(n: usize) -> Vec<String> {
    let Ok(c) = mem_conn() else {
        return Vec::new();
    };
    let mut stmt = match c.prepare(
        "SELECT fact FROM memories ORDER BY importance DESC, updated_at DESC LIMIT ?1",
    ) {
        Ok(s) => s,
        Err(_) => return Vec::new(),
    };
    stmt.query_map(rusqlite::params![n as i64], |r| r.get::<_, String>(0))
        .map(|rows| rows.filter_map(|r| r.ok()).collect())
        .unwrap_or_default()
}

/// 全部记忆（设置页审查用），更新时间倒序。
pub fn memory_all() -> Result<Vec<MemoryRow>, String> {
    memory_search("", 10_000)
}

/// 删除一条记忆，返回被删的 fact（None = 没这条）。
pub fn memory_delete(id: i64) -> Result<Option<String>, String> {
    let c = mem_conn()?;
    let fact: Option<String> = c
        .query_row("SELECT fact FROM memories WHERE id = ?1", rusqlite::params![id], |r| {
            r.get(0)
        })
        .map(Some)
        .or_else(|e| if e == rusqlite::Error::QueryReturnedNoRows { Ok(None) } else { Err(e) })
        .map_err(|e| e.to_string())?;
    if fact.is_some() {
        c.execute("DELETE FROM memories WHERE id = ?1", rusqlite::params![id])
            .map_err(|e| e.to_string())?;
    }
    Ok(fact)
}

/// 数据目录搬移后换到新库连接（与主库 `reopen` 同一套：先落 WAL 再换连接；
/// 新目录没有旧库时就地新建空库——记忆是派生物，丢了可重建，不阻断搬移）。
pub fn mem_reopen(app: &AppHandle, cfg: &AppConfig) -> Result<(), String> {
    let dir = data_dir(app, cfg);
    let new_c =
        Connection::open(dir.join("memory.db")).map_err(|e| format!("打开 memory.db 失败：{}", e))?;
    new_c
        .execute_batch(MEM_SCHEMA)
        .map_err(|e| format!("记忆表初始化失败：{}", e))?;
    let m = MEM_DB.get().ok_or_else(|| "记忆库尚未初始化".to_string())?;
    let mut g = m.lock().map_err(|e| format!("记忆库锁不可用：{}", e))?;
    let _ = g.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    *g = new_c;
    Ok(())
}

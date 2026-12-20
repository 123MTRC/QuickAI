//! 技能库 / 提示词库：**按条目分文件**存放（目录即库）。
//!
//! ## 为什么不进数据库
//! 技能天然就是「一个目录 + 一份 SKILL.md + 若干参考文件」，与市面主流技能包
//! （Claude SKILL.md / Cursor .mdc / zip 包）**同构**：导入就是解压到位，导出就是打包，
//! 用户也能直接用编辑器打开改。放进数据库反而要额外做一层「文件 ↔ 行」的转换，
//! 还丢掉可手改、可 diff、可整体拷走的好处。
//!
//! SQLite 只装**对话**（将来沉淀为知识库，需要检索，见 db.rs）。
//!
//! ## 布局与命名
//! ```text
//! <data_dir>/
//!   conversations.db              对话（SQLite）
//!   skills/<触发名>/SKILL.md     技能正文（frontmatter 记 id/name/description/mode/时间）
//!   skills/<触发名>/refs/…       技能包自带的参考文件，保持包内相对路径
//!   prompts/<名称>.md            提示词模板（frontmatter 记 id/时间）
//! ```
//!
//! **目录名/文件名跟随用户看得懂的东西**（触发名、模板名），不跟时间戳 id——
//! 文件是给用户看的，看目录就该知道是哪个技能。
//! 但**身份标识是 frontmatter 里的 `id`**，它稳定不变：
//! 改名（改 trigger / 改名称）只是一次目录重命名，id 不动，引用不断。
//!
//! frontmatter 里除 `name` / `description`（真实 SKILL.md 的标准键）外，
//! 其余是本应用私有键，其它工具会忽略，文件拿出去仍是合法的 SKILL.md。

use crate::config::{AppConfig, MediaMode, PromptTemplate, Skill, SkillRef};
use crate::db;
use crate::skill_io;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use tauri::AppHandle;

pub fn skills_dir(app: &AppHandle, cfg: &AppConfig) -> PathBuf {
    db::data_dir(app, cfg).join("skills")
}

pub fn prompts_dir(app: &AppHandle, cfg: &AppConfig) -> PathBuf {
    db::data_dir(app, cfg).join("prompts")
}

/// 内容没变就不写：保存时传的是整份列表，没动过的条目一个字节都不重写。
fn write_if_changed(path: &Path, text: &str) -> std::io::Result<bool> {
    if let Ok(old) = std::fs::read_to_string(path) {
        if old == text {
            return Ok(false);
        }
    }
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
    }
    std::fs::write(path, text)?;
    Ok(true)
}

fn mode_str(m: &Option<MediaMode>) -> &'static str {
    match m {
        None => "",
        Some(MediaMode::Chat) => "chat",
        Some(MediaMode::Image) => "image",
        Some(MediaMode::Video) => "video",
    }
}

fn mode_of(s: &str) -> Option<MediaMode> {
    match s.trim() {
        "chat" => Some(MediaMode::Chat),
        "image" => Some(MediaMode::Image),
        "video" => Some(MediaMode::Video),
        _ => None,
    }
}

fn num_of(s: Option<String>, fallback: i64) -> i64 {
    s.and_then(|x| x.trim().parse::<i64>().ok()).unwrap_or(fallback)
}

/// 把任意名字洗成合法的文件/目录名：保留字母数字（含中文），其余折叠成 `-`。
pub fn slug(raw: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in raw.trim().chars() {
        if ch.is_alphanumeric() {
            out.push(ch);
            last_dash = false;
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    out.trim_matches('-').to_string()
}

/// 技能目录名：优先用触发名，没有触发名（还没填）就用名称，都空才退回 id。
fn skill_dir_name(s: &Skill) -> String {
    let base = if !s.trigger.trim().is_empty() {
        slug(&s.trigger)
    } else {
        slug(&s.name)
    };
    if base.is_empty() {
        s.id.clone()
    } else {
        base
    }
}

/// 提示词文件名：用模板名，空则退回 id。
fn prompt_stem(p: &PromptTemplate) -> String {
    let base = slug(&p.name);
    if base.is_empty() {
        p.id.clone()
    } else {
        base
    }
}

// ---------------------------------------------------------------------------
// 技能库
// ---------------------------------------------------------------------------

/// SKILL.md 的完整内容：frontmatter（元数据）+ 正文
fn skill_text(s: &Skill) -> String {
    format!(
        "---\nid: {}\ntrigger: {}\nname: {}\ndescription: {}\nmode: {}\ncreated_at: {}\nupdated_at: {}\n---\n\n{}\n",
        s.id,
        s.trigger,
        s.name,
        s.desc,
        mode_str(&s.mode),
        s.created_at,
        s.updated_at,
        s.content
    )
}

fn parse_skill(dir: &Path, text: &str) -> Skill {
    let (fm, body) = skill_io::split_frontmatter(text);
    // 目录名会跟着 trigger 变，身份以 frontmatter 的 id 为准（老文件没有才退回目录名）
    let fallback_id = dir
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string();
    let id = skill_io::fm_get(fm, "id")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(fallback_id);
    let name = skill_io::fm_get(fm, "name").unwrap_or_else(|| id.clone());
    let desc = skill_io::fm_get(fm, "description")
        .or_else(|| skill_io::fm_get(fm, "desc"))
        .unwrap_or_default();
    let trigger = skill_io::fm_get(fm, "trigger")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| skill_io::to_trigger(&name));
    let mode = skill_io::fm_get(fm, "mode").and_then(|s| mode_of(&s));
    let now = crate::store::now_ms();
    Skill {
        id,
        trigger,
        name,
        desc,
        content: body.trim().to_string(),
        mode,
        refs: load_refs(dir),
        created_at: num_of(skill_io::fm_get(fm, "created_at"), now),
        updated_at: num_of(skill_io::fm_get(fm, "updated_at"), now),
    }
}

/// 参考文件：`<skill>/refs/` 下的全部文件，恢复成包内相对路径
fn load_refs(dir: &Path) -> Vec<SkillRef> {
    let root = dir.join("refs");
    let mut out = Vec::new();
    let mut stack = vec![root.clone()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
                continue;
            }
            let Ok(content) = std::fs::read_to_string(&p) else {
                continue;
            };
            let rel = p
                .strip_prefix(&root)
                .map(|r| r.to_string_lossy().replace('\\', "/"))
                .unwrap_or_default();
            if !rel.is_empty() {
                out.push(SkillRef { path: rel, content });
            }
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

/// 扫描现有目录，建立「frontmatter 里的 id → 目录路径」的映射。
/// 目录名可以随 trigger 改，只有 id 是稳定的，改名/删除都得靠它定位。
fn scan_skill_dirs(root: &Path) -> HashMap<String, PathBuf> {
    let mut out = HashMap::new();
    let Ok(rd) = std::fs::read_dir(root) else {
        return out;
    };
    for e in rd.flatten() {
        let dir = e.path();
        if !dir.is_dir() {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(dir.join("SKILL.md")) else {
            continue;
        };
        let (fm, _) = skill_io::split_frontmatter(&text);
        let id = skill_io::fm_get(fm, "id").filter(|s| !s.trim().is_empty());
        let id = match id {
            Some(v) => v,
            // 老文件（或用户手工放的）没有 id：退回目录名
            None => match dir.file_name().and_then(|s| s.to_str()) {
                Some(v) if !v.is_empty() => v.to_string(),
                _ => continue,
            },
        };
        out.insert(id, dir);
    }
    out
}

pub fn load_skills(app: &AppHandle, cfg: &AppConfig) -> Result<Vec<Skill>, String> {
    let root = skills_dir(app, cfg);
    let Ok(rd) = std::fs::read_dir(&root) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for e in rd.flatten() {
        let dir = e.path();
        if !dir.is_dir() {
            continue;
        }
        // 单条解析失败只跳过它自己，不影响整个库（这正是拆成独立文件的好处）
        let Ok(text) = std::fs::read_to_string(dir.join("SKILL.md")) else {
            continue;
        };
        out.push(parse_skill(&dir, &text));
    }
    out.sort_by(|a, b| a.trigger.cmp(&b.trigger));
    Ok(out)
}

/// 读出文件/目录里的 frontmatter `id`；读不出来或没有 id 就返回 `None`。
///
/// 只用于**删除前的保险**（见 `save_skills` / `save_prompts` 的删除循环）：
/// 一条内容在 `load_*` 时若读不出来，就会被跳过 → 于是"不在传入列表里" → 照删就是
/// **真删掉了用户数据**，而它可能只是暂时读不出来（磁盘抖动、被占用、编码坏了）。
/// 判据：读得出来 = 用户确实在界面上删了它 → 删；读不出来 = 不敢删 → 留着。
fn readable_id(content_path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(content_path).ok()?;
    let (fm, _) = skill_io::split_frontmatter(&text);
    skill_io::fm_get(fm, "id").filter(|s| !s.trim().is_empty())
}

pub fn save_skills(app: &AppHandle, cfg: &AppConfig, list: &[Skill]) -> Result<(), String> {
    let root = skills_dir(app, cfg);
    std::fs::create_dir_all(&root).map_err(|e| format!("创建技能目录失败：{}", e))?;
    let existing = scan_skill_dirs(&root);
    let mut used: HashSet<String> = HashSet::new();

    for s in list {
        if s.id.trim().is_empty() {
            continue;
        }
        // 重名（两个技能给了同一个触发名）时退回 id，保证目录名不撞
        let name = {
            let b = skill_dir_name(s);
            if used.contains(&b) {
                s.id.clone()
            } else {
                b
            }
        };
        used.insert(name.clone());
        let target = root.join(&name);

        // 目录名变了（改了触发名 / 名称）→ 把整个目录搬过去，id 不变
        if let Some(old) = existing.get(&s.id) {
            if *old != target {
                if target.exists() {
                    return Err(format!("技能目录 {} 已存在，无法重命名", name));
                }
                std::fs::rename(old, &target)
                    .map_err(|e| format!("重命名技能目录失败：{}", e))?;
            }
        }

        write_if_changed(&target.join("SKILL.md"), &skill_text(s))
            .map_err(|e| format!("写入技能 {} 失败：{}", s.id, e))?;
        // 参考文件各自判断「未变不写」——它们通常占体积大头，不能每次跟着重写
        for r in &s.refs {
            let p = target.join("refs").join(&r.path);
            write_if_changed(&p, &r.content)
                .map_err(|e| format!("写入参考文件 {} 失败：{}", r.path, e))?;
        }
    }

    // 列表里已经没有的（按 id 判定），整个目录删掉
    for (id, dir) in &existing {
        if !list.iter().any(|s| s.id == *id) {
            // 保险：读不出 id 的目录可能只是暂时故障（它当初就是因为这个才没进列表），
            // 照删会真丢数据 —— 留着不动。理由见 readable_id。
            if readable_id(&dir.join("SKILL.md")).is_none() {
                continue;
            }
            let _ = std::fs::remove_dir_all(dir);
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 系统提示词模板库
// ---------------------------------------------------------------------------

fn prompt_text(p: &PromptTemplate) -> String {
    format!(
        "---\nid: {}\nname: {}\ncreated_at: {}\nupdated_at: {}\n---\n\n{}\n",
        p.id, p.name, p.created_at, p.updated_at, p.content
    )
}

fn parse_prompt(text: &str, fallback_id: &str) -> PromptTemplate {
    let (fm, body) = skill_io::split_frontmatter(text);
    let id = skill_io::fm_get(fm, "id")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| fallback_id.to_string());
    let now = crate::store::now_ms();
    PromptTemplate {
        id,
        name: skill_io::fm_get(fm, "name").unwrap_or_else(|| fallback_id.to_string()),
        content: body.trim().to_string(),
        created_at: num_of(skill_io::fm_get(fm, "created_at"), now),
        updated_at: num_of(skill_io::fm_get(fm, "updated_at"), now),
    }
}

/// 扫描现有文件，建立「frontmatter 里的 id → 文件路径」的映射（文件名可随模板名改）
fn scan_prompt_files(root: &Path) -> HashMap<String, PathBuf> {
    let mut out = HashMap::new();
    let Ok(rd) = std::fs::read_dir(root) else {
        return out;
    };
    for e in rd.flatten() {
        let p = e.path();
        if !p.is_file() {
            continue;
        }
        let is_md = p
            .extension()
            .and_then(|x| x.to_str())
            .map(|x| x.eq_ignore_ascii_case("md"))
            .unwrap_or(false);
        if !is_md {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&p) else {
            continue;
        };
        let (fm, _) = skill_io::split_frontmatter(&text);
        let id = skill_io::fm_get(fm, "id").filter(|s| !s.trim().is_empty());
        let id = match id {
            Some(v) => v,
            None => match p.file_stem().and_then(|s| s.to_str()) {
                Some(v) if !v.is_empty() => v.to_string(),
                _ => continue,
            },
        };
        out.insert(id, p);
    }
    out
}

pub fn load_prompts(app: &AppHandle, cfg: &AppConfig) -> Result<Vec<PromptTemplate>, String> {
    let root = prompts_dir(app, cfg);
    let Ok(rd) = std::fs::read_dir(&root) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        if !p.is_file() {
            continue;
        }
        let is_md = p
            .extension()
            .and_then(|x| x.to_str())
            .map(|x| x.eq_ignore_ascii_case("md"))
            .unwrap_or(false);
        if !is_md {
            continue;
        }
        let Some(stem) = p.file_stem().and_then(|s| s.to_str()).map(|s| s.to_string()) else {
            continue;
        };
        let Ok(text) = std::fs::read_to_string(&p) else {
            continue;
        };
        out.push(parse_prompt(&text, &stem));
    }
    out.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    Ok(out)
}

pub fn save_prompts(
    app: &AppHandle,
    cfg: &AppConfig,
    list: &[PromptTemplate],
) -> Result<(), String> {
    let root = prompts_dir(app, cfg);
    std::fs::create_dir_all(&root).map_err(|e| format!("创建提示词目录失败：{}", e))?;
    let existing = scan_prompt_files(&root);
    let mut used: HashSet<String> = HashSet::new();

    for p in list {
        if p.id.trim().is_empty() {
            continue;
        }
        let stem = {
            let b = prompt_stem(p);
            if used.contains(&b) {
                p.id.clone()
            } else {
                b
            }
        };
        used.insert(stem.clone());
        let target = root.join(format!("{}.md", stem));

        // 模板名改了 → 文件跟着改名，id 不变
        if let Some(old) = existing.get(&p.id) {
            if *old != target {
                if target.exists() {
                    return Err(format!("提示词文件 {}.md 已存在，无法重命名", stem));
                }
                std::fs::rename(old, &target)
                    .map_err(|e| format!("重命名提示词文件失败：{}", e))?;
            }
        }

        write_if_changed(&target, &prompt_text(p))
            .map_err(|e| format!("写入提示词 {} 失败：{}", p.id, e))?;
    }

    for (id, path) in &existing {
        if !list.iter().any(|p| p.id == *id) {
            // 同 save_skills：读不出 id 的文件不删（可能只是暂时读不出来），理由见 readable_id
            if readable_id(path).is_none() {
                continue;
            }
            let _ = std::fs::remove_file(path);
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 数据目录变更时，把这两个目录一起搬走
// ---------------------------------------------------------------------------

/// 把库目录（skills / prompts）搬到新的数据目录下。目标已存在则不覆盖。
pub fn move_libs(from_data: &Path, to_data: &Path) -> Result<(), String> {
    for name in ["skills", "prompts"] {
        let f = from_data.join(name);
        let t = to_data.join(name);
        if !f.exists() {
            continue;
        }
        if t.exists() {
            return Err(format!("目标位置已存在 {}，未覆盖", t.display()));
        }
        // 同盘直接 rename；跨盘（例如从 C 盘搬到 D 盘）rename 会失败，退化为递归复制 + 删除
        if std::fs::rename(&f, &t).is_err() {
            copy_dir_all(&f, &t).map_err(|e| format!("复制 {} 失败：{}", f.display(), e))?;
            let _ = std::fs::remove_dir_all(&f);
        }
    }
    Ok(())
}

fn copy_dir_all(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for e in std::fs::read_dir(src)? {
        let e = e?;
        let p = e.path();
        let q = dst.join(e.file_name());
        if p.is_dir() {
            copy_dir_all(&p, &q)?;
        } else {
            std::fs::copy(&p, &q)?;
        }
    }
    Ok(())
}

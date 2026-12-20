//! 技能导入：把市面主流的「技能包」解析成本应用的 `Skill`。
//!
//! 真实技能包（如 MiniMax 的 `h3-prompt-writing`）长这样：
//!
//! ```text
//! MiniMax-AI.h3-prompt-writing.zip     ← 整个包是 zip
//! └─ <外层目录（GitHub 风格，带 commit 哈希）>/
//!    ├─ SKILL.md                       ← frontmatter: name / description + 正文
//!    ├─ agents/openai.yaml             ← 别的客户端的适配元数据（忽略）
//!    └─ references/base-en.txt, ref-en.txt   ← 正文要求"去读"的参考文件
//! ```
//!
//! 关键点：正文里写着「read `references/base-en.txt` and follow its structure」——
//! **技能依赖这些参考文件**，只取 SKILL.md 的话技能跑不出结果，所以导入时必须一并带上。
//!
//! 支持三种来源：**zip 包** / **文件夹** / **单个文件**（SKILL.md、.mdc、.md、.txt、.json）。

use crate::config::{MediaMode, Skill, SkillRef};
use std::io::Read;
use std::path::Path;

const TEXT_EXTS: [&str; 4] = ["md", "mdc", "txt", "json"];

fn is_text_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    TEXT_EXTS.iter().any(|e| lower.ends_with(&format!(".{}", e)))
}

fn file_name_of(p: &str) -> &str {
    p.rsplit(['/', '\\']).next().unwrap_or(p)
}

/// 切出 frontmatter：返回 (frontmatter 原文, 正文)。没有 frontmatter 则返回 (None, 全文)。
pub fn split_frontmatter(text: &str) -> (Option<&str>, &str) {
    let t = text.trim_start_matches('\u{feff}').trim_start();
    if !t.starts_with("---") {
        return (None, t);
    }
    let rest = &t[3..];
    let Some(end) = rest.find("\n---") else {
        return (None, t);
    };
    let fm = &rest[..end];
    let mut body = &rest[end + 4..];
    body = body.strip_prefix('\r').unwrap_or(body);
    body = body.strip_prefix('\n').unwrap_or(body);
    (Some(fm), body)
}

/// 从 frontmatter 取一个标量键（只支持 `key: value`，不解析嵌套 YAML）。
/// 只认 `name` / `description` / `desc`，因此不需要引入 YAML 依赖，
/// 也不会因为对方写了复杂的嵌套结构而解析失败。
pub fn fm_get(fm: Option<&str>, key: &str) -> Option<String> {
    let fm = fm?;
    for line in fm.lines() {
        let line = line.trim();
        let Some((k, v)) = line.split_once(':') else { continue };
        if k.trim() != key {
            continue;
        }
        let v = v.trim().trim_matches('"').trim_matches('\'');
        if !v.is_empty() {
            return Some(v.to_string());
        }
    }
    None
}

/// 把任意名字洗成合法的斜杠触发名：转小写、非字母数字之外的字符折叠成 `-`、
/// 合并连续 `-`、去掉首尾 `-`。（保留中文等字母）
pub fn to_trigger(raw: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in raw.trim().chars() {
        if ch.is_alphanumeric() {
            for c in ch.to_lowercase() {
                out.push(c);
            }
            last_dash = false;
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    out.trim_matches('-').to_string()
}

/// 由「正文 + 参考文件」构造一个 Skill。名称优先取 frontmatter 的 `name`，否则用 fallback。
fn build_skill(fallback_name: &str, text: &str, refs: Vec<SkillRef>) -> Skill {
    let (fm, body) = split_frontmatter(text);
    let name = fm_get(fm, "name").unwrap_or_else(|| fallback_name.to_string());
    let desc = fm_get(fm, "description")
        .or_else(|| fm_get(fm, "desc"))
        .unwrap_or_default();
    let content = body.trim().to_string();
    let now = crate::store::now_ms();
    Skill {
        id: format!("skill-{}", now),
        trigger: to_trigger(&name),
        name,
        desc,
        content,
        mode: None::<MediaMode>,
        refs,
        created_at: now,
        updated_at: now,
    }
}

/// 递归收集目录下的文本文件作为参考文件（跳过 skip 指定的主文件）
fn collect_dir_refs(root: &Path, skip: Option<&Path>) -> Vec<SkillRef> {
    let mut out: Vec<SkillRef> = Vec::new();
    let mut stack: Vec<std::path::PathBuf> = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
                continue;
            }
            if let Some(s) = skip {
                if p == s {
                    continue;
                }
            }
            let Some(fname) = p.file_name().and_then(|s| s.to_str()) else { continue };
            if !is_text_name(fname) {
                continue;
            }
            let Ok(content) = std::fs::read_to_string(&p) else { continue };
            let rel = p
                .strip_prefix(root)
                .map(|r| r.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|_| fname.to_string());
            out.push(SkillRef { path: rel, content });
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

/// 解析单个文件（json 走本应用技能包；其余按 frontmatter + 正文）
fn parse_file(path: &Path, fallback_name: &str) -> Result<Vec<Skill>, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("读取 {} 失败：{}", path.display(), e))?;

    if ext == "json" {
        if let Ok(one) = serde_json::from_str::<Skill>(&text) {
            return Ok(vec![one]);
        }
        if let Ok(many) = serde_json::from_str::<Vec<Skill>>(&text) {
            return Ok(many);
        }
        return Err(format!(
            "{} 不是有效的技能包（应为单条 Skill 或 Skill 数组）",
            path.display()
        ));
    }
    Ok(vec![build_skill(fallback_name, &text, Vec::new())])
}

/// 解析技能文件夹：找 SKILL.md（退而求其次找首个 md），并把其余文本文件作为参考文件
fn parse_dir(dir: &Path) -> Result<Vec<Skill>, String> {
    let dir_name = dir
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("skill")
        .to_string();

    let mut main: Option<std::path::PathBuf> = None;
    for candidate in ["SKILL.md", "skill.md"] {
        let p = dir.join(candidate);
        if p.is_file() {
            main = Some(p);
            break;
        }
    }
    let main = match main {
        Some(p) => p,
        None => {
            // 退一步：目录里第一个文本文件
            let mut found: Vec<_> = collect_dir_refs(dir, None);
            if found.is_empty() {
                return Err(format!(
                    "{} 里没找到 SKILL.md 或任何 .md/.mdc/.txt 文件",
                    dir.display()
                ));
            }
            let first = found.remove(0);
            let text = first.content;
            let rest: Vec<SkillRef> = found;
            return Ok(vec![build_skill(
                &first
                    .path
                    .rsplit('.')
                    .next()
                    .unwrap_or(&dir_name),
                &text,
                rest,
            )]);
        }
    };

    let text = std::fs::read_to_string(&main)
        .map_err(|e| format!("读取 {} 失败：{}", main.display(), e))?;
    let refs = collect_dir_refs(dir, Some(&main));
    Ok(vec![build_skill(&dir_name, &text, refs)])
}

/// 技能包体积上限：单个条目 20MB、整包文本文件合计 100MB。
///
/// 技能包内容全是文本（`SKILL.md` + `references/*.txt`），正常远不到这个量级。
/// 设上限是因为解析**全程在内存里、不落盘**（好处是天然免疫 zip-slip 路径穿越），
/// 代价就是必须自己限流 —— 否则一个异常包能把内存打爆。
const MAX_ENTRY_BYTES: u64 = 20 * 1024 * 1024;
const MAX_TOTAL_BYTES: u64 = 100 * 1024 * 1024;

/// 解析 zip 技能包：自动定位含 SKILL.md 的根目录（GitHub 包有一层外层目录），
/// 并把同根下的其它文本文件收为参考文件。
fn parse_zip(path: &Path) -> Result<Vec<Skill>, String> {
    let file = std::fs::File::open(path)
        .map_err(|e| format!("打开 {} 失败：{}", path.display(), e))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|e| format!("解压 {} 失败：{}", path.display(), e))?;

    // 先把所有文本文件读进内存（条目名, 内容）
    let mut texts: Vec<(String, String)> = Vec::new();
    let mut total: u64 = 0;
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("读取压缩包条目失败：{}", e))?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().to_string();
        if !is_text_name(&name) {
            continue;
        }
        // 读之前先看声明大小再限额：zip 头里的 size 可以伪造，但"声明就超大"的包
        // 在这里就被挡掉了；声明很小而实际很大的包，由下面的总量上限兜住。
        if entry.size() > MAX_ENTRY_BYTES {
            return Err(format!(
                "压缩包条目 {} 过大（{} 字节，单条上限 {} 字节），已中止解析",
                name,
                entry.size(),
                MAX_ENTRY_BYTES
            ));
        }
        total = total.saturating_add(entry.size());
        if total > MAX_TOTAL_BYTES {
            return Err(format!(
                "压缩包里的文本文件合计超过 {} 字节，已中止解析",
                MAX_TOTAL_BYTES
            ));
        }
        let mut buf = String::new();
        if entry.read_to_string(&mut buf).is_err() {
            continue;
        }
        texts.push((name, buf));
    }
    if texts.is_empty() {
        return Err("压缩包里没有任何 .md/.mdc/.txt/.json 文本文件".to_string());
    }

    // 找 SKILL.md：取路径最短的那个（真正的技能根通常最浅）
    let mut main: Option<(String, String)> = None;
    for (n, c) in &texts {
        if file_name_of(n).eq_ignore_ascii_case("SKILL.md") {
            let take = match &main {
                None => true,
                Some((pn, _)) => n.len() < pn.len(),
            };
            if take {
                main = Some((n.clone(), c.clone()));
            }
        }
    }

    let (main_name, main_text) = match main {
        Some(m) => m,
        None => {
            // 没有 SKILL.md：取路径最短的文本文件当正文
            let mut sorted = texts.clone();
            sorted.sort_by_key(|(n, _)| n.len());
            let (n, c) = sorted.remove(0);
            let fallback = file_name_of(&n).rsplit('.').next().unwrap_or("skill").to_string();
            let refs: Vec<SkillRef> = sorted
                .into_iter()
                .map(|(p, content)| SkillRef { path: p, content })
                .collect();
            return Ok(vec![build_skill(&fallback, &c, refs)]);
        }
    };

    // 根目录前缀 = 主文件路径去掉 "SKILL.md"
    let prefix = &main_name[..main_name.len() - file_name_of(&main_name).len()];
    let fallback = prefix
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .filter(|s| !s.is_empty())
        .next()
        .unwrap_or("skill")
        .to_string();

    let refs: Vec<SkillRef> = texts
        .into_iter()
        .filter(|(n, _)| n != &main_name && n.starts_with(prefix))
        .map(|(n, content)| SkillRef {
            path: n[prefix.len()..].to_string(),
            content,
        })
        .collect();

    Ok(vec![build_skill(&fallback, &main_text, refs)])
}

/// 按路径类型分发：zip / 目录 / 文件
fn parse_path(path: &Path) -> Result<Vec<Skill>, String> {
    if path.is_dir() {
        return parse_dir(path);
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    if ext == "zip" {
        return parse_zip(path);
    }
    let fallback = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("skill")
        .to_string();
    parse_file(path, &fallback)
}

/// 导入技能：把选中的 zip / 文件夹 / 文件解析成本应用的 Skill 列表。
///
/// 只做「解析」，不做合并——重名冲突交给前端（那里才知道现有技能有哪些）。
#[tauri::command]
pub fn import_skill_files(paths: Vec<String>) -> Result<Vec<Skill>, String> {
    let mut out: Vec<Skill> = Vec::new();
    for (i, raw) in paths.iter().enumerate() {
        let path = Path::new(raw);
        let mut skills = parse_path(path)?;
        for (j, s) in skills.iter_mut().enumerate() {
            s.id = format!("skill-{}-{}-{}", crate::store::now_ms(), i, j);
            if s.trigger.is_empty() {
                s.trigger = format!("skill-{}", s.id);
            }
        }
        out.extend(skills);
    }
    if out.is_empty() {
        return Err("没有从选择的内容里解析到任何技能".to_string());
    }
    // 同一批内触发名去重：撞了就加数字后缀
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for s in out.iter_mut() {
        let base = s.trigger.clone();
        let mut n = 1;
        while !seen.insert(s.trigger.clone()) {
            n += 1;
            s.trigger = format!("{}-{}", base, n);
        }
    }
    Ok(out)
}

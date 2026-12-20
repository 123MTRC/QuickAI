//! 统一的 JSON 读写：`config.json` 与 `conversations.json` 共用同一套保护。
//!
//! 以前两边各写一份落盘逻辑，结果 conversations 那侧漏掉了「原子写」和「坏档备份」：
//! 解析失败就直接 `unwrap_or_default()` 静默回退空列表 —— 等于永久丢失全部对话且无从抢救。
//! 这里把保护收敛成一份（剥 BOM / 坏档另存 / 未变不写 / 原子替换），两边都用它。

use serde::Serialize;
use serde::de::DeserializeOwned;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::AppHandle;

use crate::config::log_line;

/// 读取结果：值 + 是否解析成功 + 原始文本（原始文本供调用方做一次性迁移等）
pub struct Loaded<T> {
    pub value: T,
    /// false = 解析失败，已回退默认值并留下 `.corrupt.<时间戳>.json` 副本
    pub ok: bool,
    /// 去掉 BOM 后的原始文本
    pub raw: String,
}

/// 读取 JSON 文件：剥 BOM → 解析；解析失败先把原文件另存为 `.corrupt.<ts>.json` 再回退默认值。
/// 绝不静默丢数据：空的/不存在的文件不算损坏（不留副本），真正解析失败一定留副本。
pub fn load_json<T: DeserializeOwned + Default>(
    app: &AppHandle,
    path: &Path,
    label: &str,
) -> Loaded<T> {
    let raw = fs::read_to_string(path).unwrap_or_default();
    log_line(
        app,
        &format!("load[{}]: path={:?} bytes={}", label, path, raw.len()),
    );
    // 去掉可能的 UTF-8 BOM（某些编辑器会在文件头写入 EF BB BF），
    // 否则 serde_json 会在 line 1 column 1 直接失败
    let raw = raw.trim_start_matches('\u{feff}').to_string();
    match serde_json::from_str::<T>(&raw) {
        Ok(v) => {
            log_line(app, &format!("load[{}]: 解析成功", label));
            Loaded {
                value: v,
                ok: true,
                raw,
            }
        }
        Err(e) => {
            if raw.is_empty() {
                log_line(
                    app,
                    &format!("load[{}]: 文件为空或不存在 → 回退默认值（不生成 .corrupt 副本）", label),
                );
            } else {
                log_line(
                    app,
                    &format!("load[{}]: 解析失败 → 回退默认值：{}", label, e),
                );
                eprintln!(
                    "[quickai] {:?} 解析失败（{}）：{}；已另存损坏副本以便恢复",
                    path, label, e
                );
                let ts = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let backup = path.with_extension(format!("corrupt.{}.json", ts));
                let _ = fs::write(&backup, &raw);
            }
            Loaded {
                value: T::default(),
                ok: false,
                raw,
            }
        }
    }
}

/// tmp 文件名带 pid + 纳秒时间戳。
///
/// 不能用固定名：`config.json` 有好几个保存入口（自动保存 / 手动保存 / 窗口几何写回），
/// 它们并发时会**互踩同一个 tmp 文件** —— 一个写一半、另一个 rename 上去，
/// 最后落盘的是半截内容，配置就这么被写坏了（概率低但后果重）。
fn unique_tmp(path: &Path) -> PathBuf {
    let stem = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "data".to_string());
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    path.with_file_name(format!("{}.{}.{}.tmp", stem, std::process::id(), nanos))
}

/// 写入 JSON 文件：未变不写 + 原子替换（先写 tmp 再 rename），
/// 避免写盘中途被中断（崩溃/强杀）留下半截非法 JSON，下次加载把整份数据判成损坏。
pub fn save_json<T: Serialize + ?Sized>(
    app: &AppHandle,
    path: &Path,
    data: &T,
    label: &str,
    pretty: bool,
) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    // 序列化失败也要当错误处理，不能 unwrap —— 那是 panic，会把整个保存流程炸掉
    let text = if pretty {
        serde_json::to_string_pretty(data)
    } else {
        serde_json::to_string(data)
    }
    .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, format!("序列化失败：{}", e)))?;
    // 未变不写：自动保存会频繁整份重写，没改动时纯属无谓的磁盘写入
    if let Ok(old) = fs::read_to_string(path) {
        if old == text {
            return Ok(());
        }
    }
    let tmp = unique_tmp(path);
    fs::write(&tmp, &text)?;
    fs::rename(&tmp, path)?;
    log_line(
        app,
        &format!("save[{}]: 已写入 {} 字节", label, text.len()),
    );
    Ok(())
}

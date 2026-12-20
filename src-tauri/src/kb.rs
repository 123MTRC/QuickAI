//! 知识库（§18，搬运并适配 libr knowledge 的文档沉淀定位）。
//!
//! 与 memory.db 的分工：memory 存跨会话**事实**（派生物），
//! knowledge 存用户/模型主动策展的**文档内容**（源数据，删除不可逆）——
//! 分库遵循阶段 0.5「源 / 派生分开」。
//!
//! 向量方案（§18.1）：自算余弦，零依赖。个人规模（几千条 × 1-4k 维）
//! 暴力检索毫秒级；规模膨胀后迁移 sqlite-vec，本模块的存储按 BLOB 隔离。

use rusqlite::Connection;
use std::sync::{Mutex, MutexGuard, OnceLock};
use tauri::AppHandle;

use crate::config::{AppConfig, log_line};

static KB_DB: OnceLock<Mutex<Connection>> = OnceLock::new();

const KB_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS knowledge (
  id          INTEGER PRIMARY KEY AUTOINCREMENT,
  title       TEXT NOT NULL,
  source      TEXT NOT NULL DEFAULT '',
  content     TEXT NOT NULL,
  embedding   BLOB,
  created_at  INTEGER NOT NULL,
  updated_at  INTEGER NOT NULL,
  accessed_at INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_kb_updated ON knowledge(updated_at DESC);
"#;

/// 打开知识库（setup 里调用一次）。
pub fn kb_init(app: &AppHandle, cfg: &AppConfig) -> Result<(), String> {
    let dir = crate::db::data_dir(app, cfg);
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建数据目录失败：{}", e))?;
    let c = Connection::open(dir.join("knowledge.db"))
        .map_err(|e| format!("打开 knowledge.db 失败：{}", e))?;
    c.execute_batch("PRAGMA journal_mode=WAL;").map_err(|e| e.to_string())?;
    c.execute_batch(KB_SCHEMA).map_err(|e| format!("知识表初始化失败：{}", e))?;
    let _ = KB_DB.set(Mutex::new(c));
    Ok(())
}

fn kb_conn() -> Result<MutexGuard<'static, Connection>, String> {
    KB_DB
        .get()
        .ok_or_else(|| "知识库尚未初始化".to_string())
        .and_then(|m| m.lock().map_err(|e| format!("知识库锁不可用：{}", e)))
}

/// 一条知识条目（embedding 单独返回——检索要用，列表不用）。
#[derive(Debug, Clone, serde::Serialize)]
pub struct KbEntry {
    pub id: i64,
    pub title: String,
    pub source: String,
    pub content: String,
    pub created_at: i64,
    pub updated_at: i64,
}

/// f32 向量 ↔ BLOB（little-endian），存取都用它。
pub fn vec_to_blob(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|f| f.to_le_bytes()).collect()
}

pub fn blob_to_vec(b: &[u8]) -> Vec<f32> {
    b.chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

/// 余弦相似度（§18.1）：零依赖，维度必须一致（调用方负责判维）。
pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    let (mut dot, mut na, mut nb) = (0.0f32, 0.0f32, 0.0f32);
    for (x, y) in a.iter().zip(b.iter()) {
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    let denom = na.sqrt() * nb.sqrt();
    if denom == 0.0 {
        0.0
    } else {
        dot / denom
    }
}

/// 入库一条。embedding 传 None = 无向量（降级为纯关键词检索）。
pub fn kb_insert(
    title: &str,
    source: &str,
    content: &str,
    embedding: Option<&[f32]>,
) -> Result<i64, String> {
    let c = kb_conn()?;
    let now = crate::store::now_ms();
    c.execute(
        "INSERT INTO knowledge (title, source, content, embedding, created_at, updated_at, accessed_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?5)",
        rusqlite::params![
            title,
            source,
            content,
            embedding.map(vec_to_blob),
            now
        ],
    )
    .map_err(|e| e.to_string())?;
    Ok(c.last_insert_rowid())
}

/// 全部条目（含向量，供检索评分）。个人规模全量加载可接受；
/// 规模膨胀后再改 top-K 索引。
pub fn kb_all_with_vectors() -> Result<Vec<(KbEntry, Option<Vec<f32>>)>, String> {
    let c = kb_conn()?;
    let mut stmt = c
        .prepare(
            "SELECT id, title, source, content, embedding, created_at, updated_at
             FROM knowledge ORDER BY updated_at DESC",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| {
            let blob: Option<Vec<u8>> = r.get(4)?;
            Ok((
                KbEntry {
                    id: r.get(0)?,
                    title: r.get(1)?,
                    source: r.get(2)?,
                    content: r.get(3)?,
                    created_at: r.get(5)?,
                    updated_at: r.get(6)?,
                },
                blob.map(|b| blob_to_vec(&b)),
            ))
        })
        .map_err(|e| e.to_string())?;
    Ok(rows.filter_map(|r| r.ok()).collect())
}

/// 删除一条，返回被删标题（None = 没这条）。
pub fn kb_delete(id: i64) -> Result<Option<String>, String> {
    let c = kb_conn()?;
    let title: Option<String> = c
        .query_row("SELECT title FROM knowledge WHERE id = ?1", rusqlite::params![id], |r| {
            r.get(0)
        })
        .map(Some)
        .or_else(|e| if e == rusqlite::Error::QueryReturnedNoRows { Ok(None) } else { Err(e) })
        .map_err(|e| e.to_string())?;
    if title.is_some() {
        c.execute("DELETE FROM knowledge WHERE id = ?1", rusqlite::params![id])
            .map_err(|e| e.to_string())?;
    }
    Ok(title)
}

/// 命中刷新 accessed_at（未来按常用度排序的依据）。
pub fn kb_touch(ids: &[i64]) {
    if ids.is_empty() {
        return;
    }
    if let Ok(c) = kb_conn() {
        let list: Vec<String> = ids.iter().map(|i| i.to_string()).collect();
        let _ = c.execute(
            &format!(
                "UPDATE knowledge SET accessed_at = ?1 WHERE id IN ({})",
                list.join(",")
            ),
            rusqlite::params![crate::store::now_ms()],
        );
    }
}

/// 数据目录搬移后换连接（与 memory.db 同待遇，§18.2）。
pub fn kb_reopen(app: &AppHandle, cfg: &AppConfig) -> Result<(), String> {
    let dir = crate::db::data_dir(app, cfg);
    let new_c = Connection::open(dir.join("knowledge.db"))
        .map_err(|e| format!("打开 knowledge.db 失败：{}", e))?;
    new_c
        .execute_batch(KB_SCHEMA)
        .map_err(|e| format!("知识表初始化失败：{}", e))?;
    let m = KB_DB.get().ok_or_else(|| "知识库尚未初始化".to_string())?;
    let mut g = m.lock().map_err(|e| format!("知识库锁不可用：{}", e))?;
    let _ = g.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    *g = new_c;
    Ok(())
}

/// 启动日志用：知识库条数（失败静默 0）
pub fn kb_count() -> usize {
    kb_conn()
        .and_then(|c| {
            c.query_row("SELECT COUNT(*) FROM knowledge", [], |r| r.get::<_, i64>(0))
                .map(|v| v as usize)
                .map_err(|e| e.to_string())
        })
        .unwrap_or(0)
}

/// 供日志记录初始化结果（setup 调用）
pub fn kb_log_init(app: &AppHandle, result: &Result<(), String>) {
    match result {
        Ok(()) => log_line(app, &format!("kb: 知识库就绪（{} 条）", kb_count())),
        Err(e) => log_line(app, e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 余弦（§18.1）：同向 = 1、正交 = 0、零向量 = 0（除零保护）
    #[test]
    fn cosine_basics() {
        assert!((cosine(&[1.0, 0.0], &[1.0, 0.0]) - 1.0).abs() < 1e-6);
        assert!(cosine(&[1.0, 0.0], &[0.0, 1.0]).abs() < 1e-6);
        assert_eq!(cosine(&[0.0, 0.0], &[1.0, 2.0]), 0.0);
        // 缩放不变
        assert!((cosine(&[2.0, 2.0], &[1.0, 1.0]) - 1.0).abs() < 1e-6);
    }

    /// 向量 ↔ BLOB 往返无损
    #[test]
    fn vec_blob_roundtrip() {
        let v = vec![0.25f32, -1.5, 3.75, 0.0];
        let back = blob_to_vec(&vec_to_blob(&v));
        assert_eq!(v, back);
        assert_eq!(blob_to_vec(&[]), Vec::<f32>::new());
    }
}

//! 图床预设：一个**独立的 JSON 配置文件**，用来在「新增图床」时少填几项。
//!
//! ## 它不改动任何存储结构
//! 选定预设后生成的依然是一份普通的 `config::ImageHostConfig`（7 个字段被自动填好）。
//! 于是老配置、上传逻辑（`provider.rs::upload_image`）、备份导出全部不受影响 ——
//! **预设只是"填表辅助"，不是新的存储形态**。这是它能安全落地的前提。
//!
//! ## 两个来源，外置覆盖内置
//! - **内置**：`src/presets/image_hosts.json`，用 `include_str!` 编进 exe。
//!   存在的意义是"换台电脑开箱就有 ImgBB 可点"——它不是硬编码分支，
//!   改预设只需改这个 JSON 并重新构建。
//! - **外置**：`<data_dir>/image_hosts.presets.json`。用户可自己加，跟着数据一起搬运，
//!   **同名 id 覆盖内置** —— 于是"内置某条对不上"这件事用户自己就能修，不必动代码。
//!
//! ## 失败即"没有预设"
//! 任何一步出问题（内置文件坏了、外置文件写坏了）都只记日志并当作没有预设，
//! 绝不阻断启动。没有预设时前端自然回到"手填 7 项"的老路径。

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use tauri::AppHandle;

use crate::config::{self, AppConfig};
use crate::db;
use crate::persist;

/// 内置预设：编译进 exe。
const BUILTIN_JSON: &str = include_str!("presets/image_hosts.json");

/// 外置预设文件名（放在数据目录）
pub const EXTERNAL_FILE: &str = "image_hosts.presets.json";

/// 一条预设。字段含义与 `ImageHostConfig` 一一对应，只是多了三个"给界面看的提示"。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ImageHostPreset {
    /// 唯一 id；外置与内置相同时**覆盖**内置
    pub id: String,
    /// 展示名（新建时预填进「名称」）
    pub name: String,
    /// 上传接口地址。空且 `endpoint_user_input=true` 时表示得用户自己填（自建图床）
    pub endpoint: String,
    /// multipart 里文件字段名
    pub file_field: String,
    /// 响应 JSON 里取 URL 的点分隔路径
    pub url_path: String,
    /// 空 = `Authorization: Bearer <key>`；`header:NAME` / `query:NAME`
    pub auth_header: String,
    /// 自动删除秒数的默认值（0 = 不启用）
    pub expiration_default: u32,
    /// true = 端点由用户填（自建图床，域名人人不同）
    pub endpoint_user_input: bool,
    /// 端点输入框的提示
    pub endpoint_hint: String,
    /// API Key 输入框的提示（去哪弄 key）
    pub key_hint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct PresetFile {
    pub version: u32,
    pub presets: Vec<ImageHostPreset>,
}

/// 给前端的返回：清单 + 外置文件路径（供界面提示"想加自己的就编辑这个文件"）
#[derive(Serialize)]
pub struct PresetsResult {
    /// 合并结果：内置在前，外置新 id 追加；同名 id 外置覆盖内置
    pub presets: Vec<ImageHostPreset>,
    /// 外置预设文件的完整路径（文件可以不存在）
    pub external_path: String,
}

/// 外置预设文件路径：跟着数据目录走，所以备份/搬目录/便携版都会带上它。
pub fn external_path(app: &AppHandle, cfg: &AppConfig) -> PathBuf {
    db::data_dir(app, cfg).join(EXTERNAL_FILE)
}

/// 解析内置清单。抽成纯函数是为了能被测试直接覆盖 ——
/// `include_str!` 的 JSON 与结构体字段对不上时没有任何编译期报错，只能靠跑一遍发现。
pub fn parse_builtin() -> Result<Vec<ImageHostPreset>, String> {
    serde_json::from_str::<PresetFile>(BUILTIN_JSON)
        .map(|f| f.presets)
        .map_err(|e| e.to_string())
}

/// 合并：内置在前，外置新 id 追加，**同名 id 外置覆盖内置**；缺 id/name 的条目丢弃。
/// 同样是纯函数（不碰磁盘、不依赖 AppHandle），便于测试。
pub fn merge(
    builtin: Vec<ImageHostPreset>,
    external: Vec<ImageHostPreset>,
) -> Vec<ImageHostPreset> {
    let mut out = builtin;
    for p in external {
        match out.iter().position(|x| x.id == p.id) {
            Some(i) => out[i] = p, // 同名覆盖：内置不对，用户自己就能改
            None => out.push(p),   // 新 id 追加在后
        }
    }
    // 手写 JSON 最容易漏 id / name，没这两项的条目没有意义，丢掉
    out.retain(|p| !p.id.trim().is_empty() && !p.name.trim().is_empty());
    out
}

/// 加载并合并预设。**不会失败**（最坏情况返回空清单）。
pub fn load(app: &AppHandle, cfg: &AppConfig) -> PresetsResult {
    let builtin: Vec<ImageHostPreset> = match parse_builtin() {
        Ok(v) => v,
        Err(e) => {
            // 内置清单是编译进去的，解析失败只可能是打包时改坏了：记日志、当作没有。
            config::log_line(
                app,
                &format!("图床预设：内置清单解析失败（{}）→ 忽略", e),
            );
            Vec::new()
        }
    };

    // 外置走 persist::load_json：剥 BOM + 坏档另存 .corrupt 副本。
    // 不存在或为空 → ok=false 且不留副本，等价于"没有外置预设"。
    let path = external_path(app, cfg);
    let ext = persist::load_json::<PresetFile>(app, &path, "image_host_presets");
    let external = if ext.ok { ext.value.presets } else { Vec::new() };

    let out = merge(builtin, external);

    config::log_line(
        app,
        &format!(
            "图床预设：{} 项（外置 {:?} {}）",
            out.len(),
            path,
            if ext.ok { "已加载" } else { "无或不可用" }
        ),
    );

    PresetsResult {
        presets: out,
        external_path: path.to_string_lossy().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(id: &str, name: &str) -> ImageHostPreset {
        ImageHostPreset {
            id: id.to_string(),
            name: name.to_string(),
            ..Default::default()
        }
    }

    /// 内置 JSON 是 `include_str!` 进来的：字段写错不会有任何编译期报错，
    /// 只有跑一遍才知道对不对 —— 这条就是这个模块的"能不能用"底线。
    #[test]
    fn builtin_json_parses() {
        let list = parse_builtin().expect("内置预设 JSON 必须能解析");
        assert!(!list.is_empty(), "内置清单不应为空");
        let imgbb = list
            .iter()
            .find(|x| x.id == "imgbb")
            .expect("内置清单应包含 imgbb");
        assert_eq!(imgbb.endpoint, "https://api.imgbb.com/1/upload");
        assert_eq!(imgbb.file_field, "image");
        assert_eq!(imgbb.url_path, "data.url");
        assert_eq!(imgbb.auth_header, "query:key");
    }

    /// 自建图床的端点必须留空交给用户填，不能内置一个假域名
    #[test]
    fn self_hosted_preset_leaves_endpoint_blank() {
        let list = parse_builtin().expect("内置预设 JSON 必须能解析");
        let lsky = list.iter().find(|x| x.id == "lsky").expect("内置应含 lsky");
        assert!(lsky.endpoint_user_input);
        assert!(lsky.endpoint.is_empty());
        assert!(!lsky.endpoint_hint.is_empty());
    }

    #[test]
    fn external_overrides_builtin_by_id() {
        let builtin = vec![p("imgbb", "ImgBB"), p("other", "别的图床")];
        let mut over = p("imgbb", "我的 ImgBB");
        over.url_path = "data.image.url".to_string();
        let out = merge(builtin, vec![over, p("mine", "自建")]);
        assert_eq!(out.len(), 3);
        // 同名覆盖：位置不变、内容换成外置的
        assert_eq!(out[0].name, "我的 ImgBB");
        assert_eq!(out[0].url_path, "data.image.url");
        assert_eq!(out[1].id, "other");
        // 新 id 追加在后
        assert_eq!(out[2].id, "mine");
    }

    #[test]
    fn drops_entries_without_id_or_name() {
        assert!(merge(vec![p("", "无名"), p("x", "")], vec![]).is_empty());
    }
}

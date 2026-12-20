# QuickAI

轻量便携的 AI 助手。全局快捷键唤起小窗口、秒开、托盘常驻。

技术栈：Tauri 2（Rust）+ Vite + React 19 + TypeScript，Windows only。

> 说明：这是早期练手项目，代码按当时的实现保留，可能存在未发现的问题。

**核心原则：工具只提供能力，不提供模型。** 一切模型统一抽象成 `base_url + api_key + model` 三元组——本地 Ollama 与云端服务在代码里没有区别，只是 `base_url` 不同。核心只做能力调度与工具路由，不含任何具体工具实现，插件删掉目录即消失。

## 功能

- 全局快捷键（默认 `Alt+Space`）唤起，托盘常驻，折叠小窗
- 对话 / 绘图 / 视频三种模式，Agent 主循环支持 function calling
- 内置工具：时间、计算器、会话检索、生图、生视频、计划、子会话委派、知识库、长期记忆、文件读写
- 插件机制：目录即插件，sidecar 提供 OpenAI 兼容接口；自带联网、语音、视频三个插件
- 会话存 SQLite，支持历史检索、会话内压缩、Markdown 导出、一键备份
- 便携版：整机拷到 U 盘即用（`QUICKAI_HOME` 重定向数据目录）

## 快速开始

环境：Node.js 24、Rust 1.98+、MSVC 生成工具（C++ 桌面开发）、pnpm、WebView2。

```powershell
git clone <repo> assistant
cd assistant
pnpm install --config.node-linker=hoisted
pnpm tauri dev
```

构建 exe：

```powershell
build.cmd                  # 产出 src-tauri/target/release/quickai.exe
scripts\build_portable.cmd # 便携版，产出 dist/QuickAI/
```

日常校验与测试：

```powershell
scripts\check.cmd   # 命令登记比对 + 前端构建 + cargo check
scripts\test.cmd    # vitest + cargo test --lib
```

首次启动后到设置页添加服务（填 `base_url` / `api_key` / 模型名），再在「能力分配」里把服务挂到对话等能力槽。

## 文档

开发文档见 [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md)：环境搭建、目录结构、配置模型、命令与事件、存储、插件、Agent、图床、修改指引。

## 许可

主体代码 MIT，见 [LICENSE](LICENSE)。可选插件涉及的第三方运行时（SearXNG 为 AGPL-3.0 等）不随本仓库分发，详见 [NOTICE](NOTICE)。

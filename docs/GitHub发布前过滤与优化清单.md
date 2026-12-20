# QuickAI 仓库：过滤与优化清单

> 分析日期：2026-12-20。基于当前工作区实测，仅分析、未改动任何现有文件。
> 目的：这个练手项目要"记录一下"，先说清哪些东西不该进仓库、哪些值得顺手优化。

---

## 一句话结论

仓库底子比预想的好：`.gitignore` 和 `.gitattributes` 都已存在且写得细，工作区干净，`tsc --noEmit` 实测 **0 错误**。
真正的问题只有一个——**两个 ffmpeg 二进制已入库，占 201 MB**，加上一份 2.18 MB 的 base64 文本。
处理完这两项，`.git` 可以从 98 MB 降到几 MB。其余都是"要不要公开"的取舍，不是必须。

---

## 一、必须过滤：已入库的巨物

### 1. ffmpeg 两个可执行文件（首要问题）

| 文件 | 实测大小 | 状态 |
|---|---|---|
| `plugins/video-tool/ffmpeg.exe` | 105,423,872 字节（约 100.6 MiB） | 已被 Git 跟踪 |
| `plugins/video-tool/ffprobe.exe` | 105,221,120 字节（约 100.4 MiB） | 已被 Git 跟踪 |

- 来源：提交 `01fbb9f`（把 ffmpeg 当服务器的旧架构）时入库，现有 `.gitignore` **没有规则覆盖它们**。
- 性质：第三方二进制，`plugins/video-tool/setup.bat` 能联网重新下载，属于可再获得资源。
- 后果：单个文件刚过 GitHub 的 100 MB 警告线（不会拒收，但会告警），clone 一次要拖 201 MB，
  而 `.git/objects` 实测已有 98 MB——仓库体积几乎全在这里。
- 处理：

```bash
git rm --cached plugins/video-tool/ffmpeg.exe plugins/video-tool/ffprobe.exe
```

并在 `.gitignore` 追加：

```gitignore
# 第三方二进制：由 plugins/video-tool/setup.bat 联网重建，不入库
plugins/**/ffmpeg.exe
plugins/**/ffprobe.exe
```

注意：`git rm --cached` 只让**后续提交**不再带它们，**不会删掉历史里的 blob**。
两个方案二选一：

- **方案 A（省事，适合只做本地记录）**：就做到上面两步。工作区文件还在、插件照常能用，
  代价是历史里仍留着 201 MB。
- **方案 B（干净，适合公开仓库）**：因为没有远端，直接用 `git filter-repo` 重写历史最省事：

```bash
pip install git-filter-repo
git filter-repo --path plugins/video-tool/ffmpeg.exe --invert-paths --force
git filter-repo --path plugins/video-tool/ffprobe.exe --invert-paths --force
```

  重写后 `.git` 会从 98 MB 降到几 MB，再推到新仓库即可（无需强推，因为没有远端）。

### 2. `docs/chattool提示栏.txt`

- 实测 2,282,736 字节（约 2.18 MiB），**单行 JSON，里面是一整段 base64 PNG**。
- 它不是文档，是嵌在文本里的图片，diff 不可读、搜索会命中一整行乱码。
- 建议二选一：
  - 还有用：解码成 `docs/assets/chattool提示栏.png`（`.gitattributes` 已声明 `*.png binary`，安全），
    文档里改成图片引用；
  - 没用了：直接删除。
- 若暂时不动，至少加一条忽略：`docs/chattool提示栏.txt`。

### 3. 已经处理好的，不用再动

| 项 | 状态 |
|---|---|
| `node_modules/`（94 MB）、`dist/`（425 KB） | 已忽略，未跟踪 |
| `plugins/**/python_embeded/`、`searxng/`、`models/`、`*.gguf`、`*.bin` | 已忽略，未跟踪；其中 SearXNG 是 AGPL-3.0，不入库是对的 |
| `build_run.log` | 被 `*.log` 规则忽略，未跟踪 |
| `.env` | 已忽略；跟踪文件里只有 `plugins/web-tool/.env.example`，是示例，可留 |

---

## 二、值得优化：按投入产出排序

这些不阻塞"发仓库"，但发之前做掉最省事。项目自己的两份评估文档已经列过大部分，这里只挑当前仍然成立的。

### 1. 根 `README.md`（10 分钟，收益最大）

实测根目录**没有** README，入口藏在 `docs/README.md`，GitHub 首屏是空的。
做法：把 `docs/README.md` 的"是什么 / 文档怎么读 / 数据落在哪"浓缩到根目录，末尾指向完整文档。

### 2. `LICENSE` + `NOTICE`（5 分钟）

实测都没有。当前法律上是"保留所有权利"，项目文档里"协议干净"的声明等于没生效。
- 主体（`src/`、`src-tauri/`、`docs/`、`scripts/`）用 MIT；
- `NOTICE` 写明：`plugins/web-tool/` 可选的 SearXNG 是 AGPL-3.0，不随仓库分发；
  若自行打包含该插件的便携版再给别人，需自行履行 AGPL 义务。
- 仅自己用、不分发的话这项可以不做。

### 3. 把 `.npmrc` 的本机 workaround 标注清楚（1 分钟）

`.npmrc` 把 registry 固定到 `registry.npmmirror.com`，注释写了"本机直连不通"。
保留没问题，但建议补一句"若你那边可直连官方源，可删掉这一行"，免得别人克隆后困惑。

### 4. 巨石文件：部分已完成，剩余部分别急着动

项目文档里的拆分计划**已经执行了一部分**：`lib.rs` 拆成 8 个模块、`SettingsView` 拆出 5 个区块、
`ChatView` 拆出 3 个文件。当前仍然偏大的：

| 文件 | 实测大小 |
|---|---|
| `src-tauri/src/tools.rs` | 133,732 字节 |
| `src-tauri/src/agent.rs` | 126,419 字节 |
| `src/components/ChatView.tsx` | 125,160 字节 |

建议：**只为"记录"的话不用动**。真要继续拆，按已有计划先抽纯函数和纯展示组件，
`activeTurnIdRef` / `streamTextRef` / `filesRef` 那些状态层最后再碰——文档里明确记过动它们会踩事件顺序的坑。

### 5. 不用做的

- **CI**：文档自己的结论是单人单机不值得；想要"还能不能编译"的护栏，用 `scripts/check.cmd` 代替即可。
- **补测试**：`tsc --noEmit` 实测 0 错误，类型面已经干净；纯函数测试属于锦上添花，不影响发仓库。

### 6. 已知边界，写进 README 即可

`存疑问题清单.md` 里的"构建后首次启动丢配置"尚未根治。公开发布时在 README 里标为已知问题，
比默默留着强。

---

## 三、文档漂移：两处结论已经过时

分析时顺手核对，发现项目自己的文档有两条不再成立，后面更新文档时记得改：

| 文档 | 原说法 | 实测 |
|---|---|---|
| `工程底座说明与个人使用取舍.md` | `.gitattributes` 缺失 | 已存在，且行尾、二进制规则写得正确 |
| `巨石文件拆分计划.md` / `项目评估与同类开源项目对比.md` | 5 个历史 TS 类型错误 | `pnpm exec tsc --noEmit` 输出为空，0 错误 |

（这次没有改动这些文档，只记录事实。）

---

## 四、建议执行顺序

1. **阶段一：过滤**——`git rm --cached` 两个 exe + 补 `.gitignore` 规则；要公开就再跑 `git filter-repo`。
2. **阶段二：门面**——根 `README.md` + `LICENSE` / `NOTICE`。
3. **阶段三：可选**——`chattool提示栏.txt` 转图片、`.npmrc` 注释、巨石文件继续拆。

每阶段做完单独提交，方便回退。

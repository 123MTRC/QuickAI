import { useEffect, useRef, useState } from 'react'
import { convertFileSrc } from '@tauri-apps/api/core'
import { readWorkspaceFile, openPathExternal, saveWorkspaces, onWsMutated, type AppConfig, type WsFileContent } from '../lib/api'
import { notifyError } from '../lib/notify'
import { FileExplorer, formatWsSize } from './FileExplorer'
import { WsDialog, type WsDialogState } from './WsDialog'

interface Props {
  config: AppConfig
  /** 保存成功后同步 App 状态（与 SettingsView 的 onSaved 同语义） */
  onSaved: (c: AppConfig) => void
  /** 由 App 提供的「新建工作空间」（侧栏「＋」共用，保证逻辑单一） */
  onCreate: () => void
}

interface WsItem {
  id: string
  name: string
  path: string
  created_at?: string | null
}

/**
 * 左侧「工作空间」Tab：创建 / 管理 / 切换工作空间。
 *
 * 单激活模型：同一时刻只有一个 active_workspace，所有读 / 搜 / 生成都锚定它。
 * 数据落在**独立文件** workspaces.json 里，由本 Tab 独占读写（见 api.saveWorkspaces）——
 * 与 config.json 那条「整份覆盖」的设置保存通道彻底分开，所以设置页怎么保存都动不到这里。
 *
 * 边界：本组件只管「存在」与「激活」，**不参与任何注入过程**。
 * 注入只是在对话前由后端读取这份数据、并检查当前是否已有被激活的工作空间
 * （见 `config::active_workspace_path` 与 `file_io::workspace_index`）。
 */
export default function WorkspacePanel({ config, onSaved, onCreate }: Props) {
  const workspaces: WsItem[] = config.workspaces ?? []
  const activeId = config.active_workspace ?? null
  const active = workspaces.find((w) => w.id === activeId) ?? null
  // 文件管理器（只读 v1）：树 ↔ 预览 master-detail + 手动刷新。
  // 刷新 = 回到树视图 + bump refreshKey（已展开目录全部重拉，agent 新写的文件会出现）。
  const [viewFile, setViewFile] = useState<{ rel: string; name: string } | null>(null)
  const [refreshKey, setRefreshKey] = useState(0)
  // 已展开目录集合（本组件持有：刷新/预览切换/重挂载都不丢；切工作空间清空）
  const [expanded, setExpanded] = useState<Set<string>>(new Set())
  const toggleExpand = (rel: string) =>
    setExpanded((prev) => {
      const n = new Set(prev)
      if (n.has(rel)) n.delete(rel)
      else n.add(rel)
      return n
    })
  // 上下分栏（真机反馈：拖动控制管理区/文件区的显示范围）。topH = 上栏像素高，
  // null = 未拖过（按内容自适应）；位置存 localStorage，重开 remembers。
  const wsTopRef = useRef<HTMLDivElement | null>(null)
  const [topH, setTopH] = useState<number | null>(() => {
    const v = Number(localStorage.getItem('quickai.wsTopH'))
    return Number.isFinite(v) && v >= 110 ? v : null
  })
  const startSplitDrag = (e: React.MouseEvent) => {
    e.preventDefault()
    const startY = e.clientY
    const startH = wsTopRef.current?.getBoundingClientRect().height ?? 240
    const rootH = wsTopRef.current?.parentElement?.getBoundingClientRect().height ?? 620
    const onMove = (ev: MouseEvent) => {
      // 上栏下限 110（标题+一张工作空间卡），给文件区至少 170
      const h = Math.round(
        Math.min(Math.max(startH + (ev.clientY - startY), 110), Math.max(rootH - 170, 140)),
      )
      setTopH(h)
    }
    const onUp = () => {
      window.removeEventListener('mousemove', onMove)
      window.removeEventListener('mouseup', onUp)
      document.body.style.userSelect = ''
      setTopH((h) => {
        if (h != null) localStorage.setItem('quickai.wsTopH', String(h))
        return h
      })
    }
    document.body.style.userSelect = 'none'
    window.addEventListener('mousemove', onMove)
    window.addEventListener('mouseup', onUp)
  }

  const persist = (next: AppConfig) => {
    saveWorkspaces(next.workspaces ?? [], next.active_workspace ?? null)
      .then(() => onSaved(next))
      .catch((e) => notifyError(e, '保存工作空间失败'))
  }

  // 切换工作空间：预览与展开态作废（树的根变化由 FileExplorer 以 rootPath 为依赖自会重拉）
  useEffect(() => {
    setViewFile(null)
    setExpanded(new Set())
  }, [active?.path])

  // agent 写文件（write_file/edit_file/生图落盘/附件保存）→ 自动刷新目录树；
  // 展开态在本组件持有，刷新不会折叠
  useEffect(() => {
    let cancelled = false
    onWsMutated(() => {
      if (!cancelled) setRefreshKey((k) => k + 1)
    })
    return () => {
      cancelled = true
    }
  }, [])

  // 工作空间管理对话框（window.prompt/confirm 被 WebView 抑制，走应用内模态）
  const [wsDialog, setWsDialog] = useState<WsDialogState | null>(null)
  const setActive = (id: string) => persist({ ...config, active_workspace: id })

  const rename = (w: WsItem) => {
    setWsDialog({
      title: `重命名工作空间「${w.name}」`,
      prompt: true,
      initial: w.name,
      onOk: (name) =>
        persist({
          ...config,
          workspaces: workspaces.map((x) => (x.id === w.id ? { ...x, name } : x)),
        }),
    })
  }

  const remove = (w: WsItem) => {
    setWsDialog({
      title: `删除工作空间「${w.name}」？`,
      message: '仅从列表中移除，不删除磁盘上的文件夹与文件。',
      danger: true,
      onOk: () => {
        const next = workspaces.filter((x) => x.id !== w.id)
        const active_workspace = activeId === w.id ? (next[0]?.id ?? null) : activeId
        persist({ ...config, workspaces: next, active_workspace })
      },
    })
  }

  return (
    <div
      style={{
        padding: 12,
        display: 'flex',
        flexDirection: 'column',
        gap: 8,
        height: '100%',
        minHeight: 0,
      }}
    >
      {/* 上栏：管理区。高度可拖（startSplitDrag），拖过之后定高、内容超高自己滚动；
          未拖过按内容自适应。 */}
      <div
        ref={wsTopRef}
        style={{
          flex: 'none',
          height: topH ?? undefined,
          minHeight: 0,
          display: 'flex',
          flexDirection: 'column',
          gap: 8,
        }}
      >
        <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', flex: 'none' }}>
          <span style={{ fontWeight: 600 }}>工作空间</span>
          <button className="btn" onClick={onCreate}>
            + 新建
          </button>
        </div>
        <div style={{ flex: 1, minHeight: 0, overflowY: 'auto', display: 'flex', flexDirection: 'column', gap: 8 }}>
          {workspaces.length === 0 ? (
            <div className="hint">
              还没有工作空间。点「新建」选一个文件夹作为工作空间——之后模型的 glob / 搜索会以它为根，
              生成的图片 / 视频也会落进它的 <code>images</code> / <code>videos</code> 子目录。
            </div>
          ) : (
            <ul style={{ listStyle: 'none', margin: 0, padding: 0, display: 'flex', flexDirection: 'column', gap: 8 }}>
              {workspaces.map((w) => {
                const isActive = w.id === activeId
                return (
                  <li
                    key={w.id}
                    style={{
                      border: `1px solid ${isActive ? 'var(--accent, #4a8)' : '#ddd'}`,
                      borderRadius: 8,
                      padding: 8,
                      background: isActive ? 'rgba(74,136,68,0.08)' : 'transparent',
                    }}
                  >
                    <div style={{ display: 'flex', alignItems: 'center', gap: 6, flexWrap: 'wrap' }}>
                      <span style={{ fontWeight: isActive ? 600 : 400, flex: 1 }}>
                        {isActive ? '● ' : ''}
                        {w.name}
                      </span>
                      {!isActive && (
                        <button className="btn-sm" onClick={() => setActive(w.id)}>
                          设为当前
                        </button>
                      )}
                      <button className="btn-sm" onClick={() => rename(w)}>
                        重命名
                      </button>
                      <button className="btn-sm danger" onClick={() => remove(w)}>
                        删除
                      </button>
                    </div>
                    <div
                      style={{
                        marginTop: 6,
                        fontSize: 12,
                        color: '#888',
                        wordBreak: 'break-all',
                      }}
                      title={w.path}
                    >
                      {w.path}
                    </div>
                  </li>
                )
              })}
            </ul>
          )}

          {/* 「当前工作空间」信息块已删除（真机反馈：没什么用）——它的位置就是文件
              管理器：列表下方直接是文件区，占满剩余高度。仅在未激活任何工作空间时
              保留一条引导提示。 */}
          {!active && (
            <div className="hint" style={{ flex: 'none' }}>
              尚未激活任何工作空间：先新建或「设为当前」，下方就会出现这个空间的文件树。
            </div>
          )}
        </div>
      </div>

      {/* 上下分栏分隔条：拖动调整管理区/文件区的显示范围（真机反馈） */}
      {active && <div className="ws-divider" onMouseDown={startSplitDrag} title="拖动调整上下显示范围" />}

      {active && (
        <div
          className="ws-files"
          style={{
            flex: 1,
            minHeight: 0,
            display: 'flex',
            flexDirection: 'column',
            gap: 6,
            minWidth: 0,
          }}
        >
          <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between' }}>
            <span style={{ fontWeight: 600 }}>文件</span>
            <button
              className="btn-sm"
              title="重新加载目录树（agent 新写的文件会出现）"
              onClick={() => {
                setViewFile(null)
                setRefreshKey((k) => k + 1)
              }}
            >
              刷新
            </button>
          </div>
          {viewFile ? (
            <FilePreview
              rootPath={active.path}
              rel={viewFile.rel}
              name={viewFile.name}
              onBack={() => setViewFile(null)}
            />
          ) : (
            <FileExplorer
              rootPath={active.path}
              onOpenFile={(rel, name) => setViewFile({ rel, name })}
              refreshKey={refreshKey}
              expanded={expanded}
              onToggleExpand={toggleExpand}
              onMutated={(affected, expandRel) => {
                // 写操作后：整树重拉；被删/改名的条目正是预览中的文件（或其祖先）→ 关预览
                setRefreshKey((k) => k + 1)
                if (expandRel) {
                  setExpanded((prev) => new Set(prev).add(expandRel))
                }
                if (affected) {
                  setViewFile((v) =>
                    v && (v.rel === affected || v.rel.startsWith(`${affected}/`)) ? null : v,
                  )
                }
              }}
            />
          )}
        </div>
      )}
      {wsDialog && <WsDialog state={wsDialog} onClose={() => setWsDialog(null)} />}
    </div>
  )
}

// ---- 文件预览（master-detail 的 detail）----
// 文本 → 等宽 pre（后端 ≤256KB，超出截断标注）；图片/音视频 → 资产协议直渲染
// （不经 base64 IPC）；二进制 → 元信息卡片。所有类型都带「打开」按钮
// （tauri-plugin-opener 调系统默认程序，D3 的逃生通道）。
const IMAGE_EXTS = ['png', 'jpg', 'jpeg', 'gif', 'webp', 'bmp', 'ico', 'svg']
const VIDEO_EXTS = ['mp4', 'webm', 'mov', 'mkv']
const AUDIO_EXTS = ['mp3', 'wav', 'ogg', 'flac', 'm4a']

function FilePreview({
  rootPath,
  rel,
  name,
  onBack,
}: {
  rootPath: string
  rel: string
  name: string
  onBack: () => void
}) {
  const [data, setData] = useState<WsFileContent | null>(null)
  const [err, setErr] = useState('')
  const ext = name.includes('.') ? name.split('.').pop()!.toLowerCase() : ''
  const isImage = IMAGE_EXTS.includes(ext)
  const isVideo = VIDEO_EXTS.includes(ext)
  const isAudio = AUDIO_EXTS.includes(ext)
  const abs = `${rootPath.replace(/\\/g, '/').replace(/\/+$/, '')}/${rel}`
  const needsRead = !isImage && !isVideo && !isAudio

  useEffect(() => {
    if (!needsRead) return
    let cancelled = false
    setData(null)
    setErr('')
    readWorkspaceFile(rel)
      .then((d) => {
        if (!cancelled) setData(d)
      })
      .catch((e) => {
        if (!cancelled) setErr(String(e))
      })
    return () => {
      cancelled = true
    }
  }, [rel, needsRead])

  return (
    <div className="ws-preview">
      <div className="ws-preview-bar">
        <button className="btn-sm" onClick={onBack}>
          ← 文件
        </button>
        <span className="ws-preview-name" title={abs}>
          {name}
        </span>
        <button
          className="btn-sm"
          title="用系统默认程序打开"
          onClick={() => openPathExternal(abs).catch((e) => notifyError(e, '打开失败'))}
        >
          打开
        </button>
      </div>
      {isImage ? (
        <img className="ws-preview-media" src={convertFileSrc(abs)} alt={name} />
      ) : isVideo ? (
        <video className="ws-preview-media" src={convertFileSrc(abs)} controls />
      ) : isAudio ? (
        <audio className="ws-preview-audio" src={convertFileSrc(abs)} controls />
      ) : err ? (
        <div className="ws-preview-meta">读取失败：{err}</div>
      ) : !data ? (
        <div className="ws-preview-meta">加载中…</div>
      ) : !data.is_text ? (
        <div className="ws-preview-meta">
          二进制文件 · {formatWsSize(data.size)}——点「打开」用系统程序查看。
        </div>
      ) : (
        <>
          {data.truncated && (
            <div className="ws-preview-meta">
              文件较大，仅显示前 256KB——点「打开」查看全文。
            </div>
          )}
          <pre className="ws-preview-text">{data.content}</pre>
        </>
      )}
    </div>
  )
}

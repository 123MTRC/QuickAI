import { useCallback, useEffect, useState } from 'react'
import { createPortal } from 'react-dom'
import {
  createWorkspaceEntry,
  deleteWorkspaceEntry,
  listWorkspaceDir,
  openPathExternal,
  renameWorkspaceEntry,
  type WsDirEntry,
} from '../lib/api'
import { notifyError } from '../lib/notify'
import { WsDialog, type WsDialogState } from './WsDialog'

// 工作空间文件树（只读 v1，参考 assistant-new 的 FileExplorer）：
// 懒加载——点开目录才拉一层子项；根由后端按当前激活工作空间解析，前端只传 rel。
// 隐藏文件照常显示（D4 用户裁定：默认不跳过）。

interface FileNode {
  name: string
  /** 相对工作空间根的路径（正斜杠），后端凭它做边界校验 */
  rel: string
  isDir: boolean
  size: number
  children?: FileNode[]
  loaded?: boolean
}

function joinRel(parent: string, name: string): string {
  return parent ? `${parent}/${name}` : name
}

function Chevron({ open }: { open: boolean }) {
  return (
    <svg
      width="10"
      height="10"
      viewBox="0 0 10 10"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.8"
      strokeLinecap="round"
      strokeLinejoin="round"
      className="ws-chev"
      style={{ transform: open ? 'rotate(90deg)' : 'none' }}
    >
      <polyline points="3 2 7 5 3 8" />
    </svg>
  )
}

/** 文件类型小图标：目录用文件夹，文件按扩展名着色（代码蓝 / 文本黄 / 其它灰） */
function FileGlyph({ name, isDir }: { name: string; isDir: boolean }) {
  if (isDir) {
    return (
      <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" className="ws-glyph">
        <path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" />
      </svg>
    )
  }
  const ext = name.split('.').pop()?.toLowerCase() ?? ''
  const color = ['ts', 'tsx', 'js', 'jsx', 'mjs', 'py', 'rs', 'go', 'c', 'cpp', 'h', 'sh'].includes(ext)
    ? '#4aa3ff'
    : ['json', 'md', 'txt', 'toml', 'yml', 'yaml', 'css', 'html', 'log', 'ini', 'cfg'].includes(ext)
      ? '#e0b341'
      : 'var(--text-tertiary, #8a8f98)'
  return (
    <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke={color} strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" className="ws-glyph">
      <path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z" />
      <polyline points="14 3 14 8 19 8" />
    </svg>
  )
}

export function formatWsSize(n: number): string {
  if (n < 1024) return `${n} B`
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`
  if (n < 1024 * 1024 * 1024) return `${(n / 1024 / 1024).toFixed(1)} MB`
  return `${(n / 1024 / 1024 / 1024).toFixed(1)} GB`
}

function TreeNode({
  node,
  depth,
  expanded,
  onToggleExpand,
  onOpenFile,
  refreshKey,
  onNodeContext,
}: {
  node: FileNode
  depth: number
  /** 展开态集合由父层（WorkspacePanel）持有：刷新/重挂载都不丢 */
  expanded: Set<string>
  onToggleExpand: (rel: string) => void
  onOpenFile: (rel: string, name: string) => void
  refreshKey: number
  onNodeContext: (node: FileNode, x: number, y: number) => void
}) {
  const open = expanded.has(node.rel)
  const [children, setChildren] = useState<FileNode[]>(node.children ?? [])
  const [loading, setLoading] = useState(false)

  // 无 loaded 门控：每次调用都重新拉取——展开时、refreshKey 变化时都靠它刷新
  const loadChildren = useCallback(async () => {
    setLoading(true)
    try {
      const { entries, hidden } = await listWorkspaceDir(node.rel)
      const mapped: FileNode[] = entries.map((e: WsDirEntry) => ({
        name: e.name,
        rel: joinRel(node.rel, e.name),
        isDir: e.is_dir,
        size: e.size,
      }))
      if (hidden > 0) {
        mapped.push({
          name: `…（还有 ${hidden} 项未显示）`,
          rel: '',
          isDir: false,
          size: 0,
        })
      }
      setChildren(mapped)
    } catch {
      // 目录读失败（权限/竞态）：展开为空，不算致命
      setChildren([])
    } finally {
      setLoading(false)
    }
  }, [node.rel])

  // 展开 → 拉取；已展开时 refreshKey 变化（刷新/agent 写文件事件）→ 重拉
  useEffect(() => {
    if (open) void loadChildren()
  }, [open, refreshKey, loadChildren])

  const handleClick = () => {
    if (!node.rel) return // 占位行不可点
    if (node.isDir) {
      onToggleExpand(node.rel)
    } else {
      onOpenFile(node.rel, node.name)
    }
  }

  return (
    <div>
      <div
        className="ws-tree-row"
        style={{ paddingLeft: 8 + depth * 14 }}
        onClick={handleClick}
        onContextMenu={(e) => {
          e.preventDefault()
          e.stopPropagation() // 别冒泡到树容器把节点菜单覆盖成根菜单
          onNodeContext(node, e.clientX, e.clientY)
        }}
        title={node.rel}
      >
        {node.isDir ? (
          <Chevron open={open} />
        ) : (
          <span className="ws-chev-space" />
        )}
        <FileGlyph name={node.name} isDir={node.isDir} />
        <span className="ws-tree-name">{node.name}</span>
        {!node.isDir && node.size > 0 && (
          <span className="ws-tree-size">{formatWsSize(node.size)}</span>
        )}
        {loading && <span className="ws-tree-loading">…</span>}
      </div>
      {node.isDir && open && (
        <div>
          {loading && children.length === 0 && (
            <div className="ws-tree-empty" style={{ paddingLeft: 8 + (depth + 1) * 14 }}>
              加载中…
            </div>
          )}
          {children.map((child) => (
            <TreeNode
              key={child.rel || child.name}
              node={child}
              depth={depth + 1}
              expanded={expanded}
              onToggleExpand={onToggleExpand}
              onOpenFile={onOpenFile}
              refreshKey={refreshKey}
              onNodeContext={onNodeContext}
            />
          ))}
          {children.length === 0 && !loading && (
            <div className="ws-tree-empty" style={{ paddingLeft: 8 + (depth + 1) * 14 }}>
              空文件夹
            </div>
          )}
        </div>
      )}
    </div>
  )
}

export function FileExplorer({
  rootPath,
  onOpenFile,
  refreshKey = 0,
  onMutated,
  expanded,
  onToggleExpand,
}: {
  /** 工作空间绝对路径（仅用于悬停提示展示完整位置） */
  rootPath: string
  onOpenFile: (rel: string, name: string) => void
  refreshKey?: number
  /** 任何写操作成功后回调（受影响条目 rel；null=仅刷新），父层据此刷新树/关预览 */
  onMutated?: (affectedRel: string | null, expandRel?: string) => void
  /** 已展开目录集合（父层持有：刷新/重挂载/预览切换都不丢） */
  expanded: Set<string>
  onToggleExpand: (rel: string) => void
}) {
  const [roots, setRoots] = useState<FileNode[]>([])
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState<string | null>(null)
  // 右键菜单：node=null 表示树空白处（根目录菜单）
  const [menu, setMenu] = useState<{
    x: number
    y: number
    node: { rel: string; name: string; isDir: boolean } | null
  } | null>(null)
  // 确认/输入模态（window.confirm/prompt 被 WebView 抑制，一律走应用内模态）
  const [dialog, setDialog] = useState<WsDialogState | null>(null)

  const openMenu = (
    node: { rel: string; name: string; isDir: boolean } | null,
    x: number,
    y: number,
  ) => {
    setMenu({
      x: Math.min(x, window.innerWidth - 190),
      y: Math.min(y, window.innerHeight - 290),
      node,
    })
  }

  // 菜单开着时：任意点击/Esc/窗口缩放都关闭
  useEffect(() => {
    if (!menu) return
    const close = () => setMenu(null)
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') close()
    }
    window.addEventListener('click', close)
    window.addEventListener('resize', close)
    window.addEventListener('keydown', onKey)
    return () => {
      window.removeEventListener('click', close)
      window.removeEventListener('resize', close)
      window.removeEventListener('keydown', onKey)
    }
  }, [menu])

  // ---- 右键动作（写操作成功统一走 onMutated 刷新 + 预览失效）----
  const doCreate = async (dirRel: string, isDir: boolean, name: string) => {
    try {
      await createWorkspaceEntry(dirRel, name, isDir)
      onMutated?.(null, dirRel)
    } catch (e) {
      notifyError(e, '创建失败')
    }
  }
  const doRename = async (node: { rel: string; name: string }, name: string) => {
    try {
      await renameWorkspaceEntry(node.rel, name)
      onMutated?.(node.rel) // 旧路径失效：预览若正开着它就关掉
    } catch (e) {
      notifyError(e, '重命名失败')
    }
  }
  const doDelete = async (node: { rel: string; name: string; isDir: boolean }) => {
    try {
      await deleteWorkspaceEntry(node.rel, node.isDir)
      onMutated?.(node.rel)
    } catch (e) {
      notifyError(e, '删除失败')
    }
  }
  const doInsertInput = (node: { rel: string; name: string; isDir: boolean }) => {
    if (node.isDir) {
      // 目录没有内容可引用：插相对路径文本
      window.dispatchEvent(
        new CustomEvent('quickai:insert-input', { detail: `${node.rel}/` }),
      )
      return
    }
    // 文件：走 @ 引用形式（ChatView 收到后读盘建附件 chip 并插入 @N）
    const abs = `${rootPath.replace(/\\/g, '/').replace(/\/+$/, '')}/${node.rel}`
    window.dispatchEvent(
      new CustomEvent('quickai:attach-from-workspace', {
        detail: { rel: node.rel, name: node.name, abs },
      }),
    )
  }
  const doOpenSystem = (node: { rel: string }) => {
    const abs = `${rootPath.replace(/\\/g, '/').replace(/\/+$/, '')}/${node.rel}`
    openPathExternal(abs).catch((e) => notifyError(e, '打开失败'))
  }

  const ctxBtn = (label: string, danger: boolean, fn: () => void) => (
    <button key={label} className={danger ? 'ws-ctx-item danger' : 'ws-ctx-item'} onClick={fn}>
      {label}
    </button>
  )

  useEffect(() => {
    let cancelled = false
    setLoading(true)
    setError(null)
    listWorkspaceDir('')
      .then(({ entries, hidden }) => {
        if (cancelled) return
        const mapped: FileNode[] = entries.map((e: WsDirEntry) => ({
          name: e.name,
          rel: joinRel('', e.name),
          isDir: e.is_dir,
          size: e.size,
        }))
        if (hidden > 0) {
          mapped.push({ name: `…（还有 ${hidden} 项未显示）`, rel: '', isDir: false, size: 0 })
        }
        setRoots(mapped)
      })
      .catch((e) => {
        if (!cancelled) setError(String(e))
      })
      .finally(() => {
        if (!cancelled) setLoading(false)
      })
    return () => {
      cancelled = true
    }
    // rootPath 变化 = 切换了工作空间，强制重拉
  }, [rootPath, refreshKey])

  if (loading) return <div className="ws-tree-empty">加载文件…</div>
  if (error) return <div className="ws-tree-empty ws-tree-error">无法读取目录：{error}</div>

  return (
    <div
      className="ws-tree"
      onContextMenu={(e) => {
        // 树空白处（非节点行）= 根目录菜单
        if (e.target === e.currentTarget) {
          e.preventDefault()
          openMenu(null, e.clientX, e.clientY)
        }
      }}
    >
      {roots.map((node) => (
        <TreeNode
          key={node.rel}
          node={node}
          depth={0}
          expanded={expanded}
          onToggleExpand={onToggleExpand}
          onOpenFile={onOpenFile}
          refreshKey={refreshKey}
          onNodeContext={(n, x, y) => openMenu(n, x, y)}
        />
      ))}
      {roots.length === 0 && <div className="ws-tree-empty">空目录（右键可新建）</div>}
      {menu &&
        createPortal(
        <div className="ws-ctx" style={{ left: menu.x, top: menu.y }}>
          {menu.node ? (
            menu.node.isDir ? (
              <>
                {ctxBtn('新建文件', false, () => {
                  const d = menu.node!.rel
                  setMenu(null)
                  setDialog({ title: '新建文件（含后缀，如 note.md）', prompt: true, onOk: (name) => void doCreate(d, false, name) })
                })}
                {ctxBtn('新建文件夹', false, () => {
                  const d = menu.node!.rel
                  setMenu(null)
                  setDialog({ title: '新建文件夹', prompt: true, onOk: (name) => void doCreate(d, true, name) })
                })}
                {ctxBtn('重命名', false, () => {
                  const n = menu.node!
                  setMenu(null)
                  setDialog({ title: `重命名「${n.name}」`, prompt: true, initial: n.name, onOk: (name) => void doRename(n, name) })
                })}
                {ctxBtn('删除…', true, () => {
                  const n = menu.node!
                  setMenu(null)
                  setDialog({
                    title: `删除目录「${n.name}」？`,
                    message: '目录及其全部内容将被删除，不可恢复。',
                    danger: true,
                    onOk: () => void doDelete(n),
                  })
                })}
                {ctxBtn('刷新', false, () => {
                  onMutated?.(null)
                  setMenu(null)
                })}
                {ctxBtn('插入输入框', false, () => {
                  doInsertInput(menu.node!)
                  setMenu(null)
                })}
              </>
            ) : (
              <>
                {ctxBtn('预览', false, () => {
                  onOpenFile(menu.node!.rel, menu.node!.name)
                  setMenu(null)
                })}
                {ctxBtn('用系统程序打开', false, () => {
                  doOpenSystem(menu.node!)
                  setMenu(null)
                })}
                {ctxBtn('重命名', false, () => {
                  const n = menu.node!
                  setMenu(null)
                  setDialog({ title: `重命名「${n.name}」`, prompt: true, initial: n.name, onOk: (name) => void doRename(n, name) })
                })}
                {ctxBtn('删除…', true, () => {
                  const n = menu.node!
                  setMenu(null)
                  setDialog({
                    title: `删除文件「${n.name}」？`,
                    message: '文件将被删除，不可恢复。',
                    danger: true,
                    onOk: () => void doDelete(n),
                  })
                })}
                {ctxBtn('插入输入框', false, () => {
                  doInsertInput(menu.node!)
                  setMenu(null)
                })}
              </>
            )
          ) : (
            <>
              {ctxBtn('新建文件（根目录）', false, () => {
                setMenu(null)
                setDialog({ title: '新建文件（含后缀，如 note.md）', prompt: true, onOk: (name) => void doCreate('', false, name) })
              })}
              {ctxBtn('新建文件夹（根目录）', false, () => {
                setMenu(null)
                setDialog({ title: '新建文件夹', prompt: true, onOk: (name) => void doCreate('', true, name) })
              })}
              {ctxBtn('刷新', false, () => {
                onMutated?.(null)
                setMenu(null)
              })}
            </>
          )}
        </div>,
        document.body,
      )}
      {dialog && <WsDialog state={dialog} onClose={() => setDialog(null)} />}
    </div>
  )
}

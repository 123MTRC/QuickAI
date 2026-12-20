import { useEffect, useRef, useState } from 'react'
import { createPortal } from 'react-dom'

// 应用内「确认 / 输入」模态（工作空间面板与文件管理器共用）。
// window.confirm/prompt 在 Tauri WebView 里被抑制（无 UI 或静默返回），
// 一切需要用户确认/输入的场景都走这个组件。

export interface WsDialogState {
  title: string
  /** confirm 模式的说明文案（prompt 模式可作输入框上方的提示） */
  message?: string
  /** true = 带输入框（新建/重命名）；false = 纯确认（删除） */
  prompt?: boolean
  /** prompt 模式输入框初值（重命名预填当前名） */
  initial?: string
  /** 危险操作（删除）：确定键标红 */
  danger?: boolean
  /** 确定回调；prompt 模式收到的是 trim 后的输入值 */
  onOk: (value: string) => void
}

export function WsDialog({ state, onClose }: { state: WsDialogState; onClose: () => void }) {
  const [value, setValue] = useState(state.initial ?? '')
  const inputRef = useRef<HTMLInputElement>(null)
  useEffect(() => {
    inputRef.current?.focus()
    inputRef.current?.select()
  }, [])
  const ok = () => {
    if (state.prompt && !value.trim()) return
    state.onOk(state.prompt ? value.trim() : '')
    onClose()
  }
  // portal 到 body：侧栏有 transform+z-index 自成层叠上下文，模态困在里面会被
  // 对话区盖住（真机踩过）；挂到根后 z-index 才是全局比较。
  return createPortal(
    <div className="ws-dialog-mask" onMouseDown={onClose}>
      <div className="ws-dialog" onMouseDown={(e) => e.stopPropagation()}>
        <div className="ws-dialog-title">{state.title}</div>
        {state.message && <div className="ws-dialog-msg">{state.message}</div>}
        {state.prompt && (
          <input
            ref={inputRef}
            className="ws-dialog-input"
            value={value}
            onChange={(e) => setValue(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter') ok()
              if (e.key === 'Escape') onClose()
            }}
          />
        )}
        <div className="ws-dialog-btns">
          <button className="btn-sm" onClick={onClose}>
            取消
          </button>
          <button
            className={`btn-sm${state.danger ? ' danger' : ''}`}
            disabled={state.prompt && !value.trim()}
            onClick={ok}
          >
            确定
          </button>
        </div>
      </div>
    </div>,
    document.body,
  )
}

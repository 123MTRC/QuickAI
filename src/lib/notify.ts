// 统一的用户可见「提示 / 错误」出口。
//
// 以前三种方式混用：`alert()` 弹窗、`console.error()` 静默、界面上的红色错误条。
// 2026-11-01 修复：Tauri 的 WebView **抑制 JS 原生对话框**（alert/confirm/prompt
// 全部无 UI 或静默返回），alert 出口等于完全吞掉用户反馈——真机表现为「打开失败
// 没有任何提示」「删除没有确认」。现在约定：
//
//   - **需要让用户知道的失败** → `notifyError(e, '上下文')`（记日志 + toast）
//   - **普通提示**（不是错误）→ `notify(文案)`
//   - **纯后台、用户无感的失败**（如取消事件订阅失败）→ 仍用 `console.error`
//   - **需要用户确认/输入** → 不要用 window.confirm/prompt（同样被抑制），
//     用应用内模态（见 components/WsDialog.tsx）
//
// Toast 呈现：本文件只发事件，`components/ToastHost.tsx` 在 App 挂载的唯一渲染点。

/** 把未知异常整理成一句话文案 */
export function errText(e: unknown): string {
  if (e instanceof Error) return e.message
  if (typeof e === 'string') return e
  try {
    return JSON.stringify(e)
  } catch {
    return String(e)
  }
}

/** 统一的错误出口：记日志 + toast（kind=error） */
export function notifyError(e: unknown, context?: string): void {
  const msg = errText(e)
  const text = context ? `${context}：${msg}` : msg
  console.error(text)
  notify(text, 'error')
}

/** 普通提示（不是错误）；与 notifyError 分开只为语义清晰 */
export function notify(message: string, kind: 'info' | 'error' = 'info'): void {
  window.dispatchEvent(
    new CustomEvent('quickai:toast', { detail: { kind, text: message } }),
  )
}

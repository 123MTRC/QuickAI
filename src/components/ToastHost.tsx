import { useEffect, useState } from 'react'

// 全局 toast 渲染点（App 挂载一次）：notify/notifyError 只发
// quickai:toast 事件，这里统一呈现——替代被 WebView 抑制的 alert()。
interface ToastItem {
  id: number
  kind: 'info' | 'error'
  text: string
}

let seq = 0

export default function ToastHost() {
  const [items, setItems] = useState<ToastItem[]>([])
  useEffect(() => {
    const onToast = (e: Event) => {
      const d = (e as CustomEvent<{ kind: 'info' | 'error'; text: string }>).detail
      if (!d?.text) return
      const id = ++seq
      setItems((prev) => [...prev.slice(-4), { id, kind: d.kind, text: d.text }])
      window.setTimeout(() => {
        setItems((prev) => prev.filter((t) => t.id !== id))
      }, d.kind === 'error' ? 6000 : 3500)
    }
    window.addEventListener('quickai:toast', onToast)
    return () => window.removeEventListener('quickai:toast', onToast)
  }, [])
  if (items.length === 0) return null
  return (
    <div className="toast-host">
      {items.map((t) => (
        <div key={t.id} className={`toast toast-${t.kind}`}>
          {t.text}
        </div>
      ))}
    </div>
  )
}

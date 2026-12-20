import { useCallback, useRef, useState } from 'react'

/**
 * 「行内编辑列表项」的通用状态机。
 *
 * 这个模式在本项目已出现多处（侧边栏的提示词模板 / 对话标题、设置页的服务 / 图床 / 插件），
 * 行为几乎一致：同一时刻只有一项在编辑、同一个按钮在「编辑 / 保存」之间切换、
 * 切到另一项时先把当前项提交掉、面板收起时自动提交并退出。这里把它收成一份，
 * 避免每处各写一遍、也避免行为漂移。
 *
 * **关键语义（与全局保存策略一致）**：
 * - **未改动就点「保存」→ 直接退出编辑，不触发 `onSave`**，因此**不产生任何写入**，
 *   效果等同于「取消」；
 * - 只有真的改动过才调用 `onSave`；
 * - 落盘层（`config::save` → `persist::save_json`）还有一层「整份未变不写」兜底，
 *   所以这里是第一道、持久层是第二道。
 */
export interface InlineEditOptions<T> {
  /** 判断"编辑缓冲"与"原始记录"是否一致；不传则视为总是改过 */
  isEqual?: (a: T, b: T) => boolean
  /** 只有真的改动过才会被调用 */
  onSave: (item: T) => void
}

export function useInlineEdit<T extends { id: string }>({ isEqual, onSave }: InlineEditOptions<T>) {
  const [editingId, setEditingId] = useState<string | null>(null)
  /** 当前编辑缓冲（进入编辑时由原记录拷贝而来） */
  const [buffer, setBuffer] = useState<T | null>(null)
  /** 进入编辑时的原始记录，用于"有没有真的改过"的比较 */
  const originalRef = useRef<T | null>(null)

  /** 改缓冲里的若干字段 */
  const patch = useCallback((p: Partial<T>) => {
    setBuffer((b) => (b ? { ...b, ...p } : b))
  }, [])

  /** 进入某项编辑（不传 onSave，新增时用它） */
  const startEdit = useCallback((item: T) => {
    originalRef.current = item
    setBuffer({ ...item })
    setEditingId(item.id)
  }, [])

  /** 提交：未改动 → 直接退出（不写）；改动过 → onSave 后退出 */
  const commit = useCallback(() => {
    const orig = originalRef.current
    const next = buffer
    const changed = orig && next ? (isEqual ? !isEqual(next, orig) : true) : true
    if (changed && next) onSave(next)
    originalRef.current = null
    setBuffer(null)
    setEditingId(null)
  }, [buffer, isEqual, onSave])

  /** 取消：直接退出编辑，不保存（与"未改动的保存"结果相同，都不会写入） */
  const cancel = useCallback(() => {
    originalRef.current = null
    setBuffer(null)
    setEditingId(null)
  }, [])

  /** 点「编辑 / 保存」：正在编辑该项→提交；否则→先提交上一项，再进入该项编辑 */
  const toggle = useCallback(
    (item: T) => {
      if (editingId === item.id) {
        commit()
        return
      }
      if (editingId) commit()
      startEdit(item)
    },
    [editingId, commit, startEdit],
  )

  return { editingId, buffer, patch, startEdit, commit, cancel, toggle }
}

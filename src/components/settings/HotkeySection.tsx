// 「快捷键」区块：唤起热键（点击录制）+ 应用内快捷键（逐项可录制/恢复默认）。
// 应用内键位存 config.shortcuts（action id → "Alt+KeyQ" 格式），缺省用内置默认。
//
// 从 `SettingsView.tsx` 拆出（计划见 `docs/巨石文件拆分计划.md`）。

import { SHORTCUT_DEFAULTS, SHORTCUT_LABELS } from '../../lib/api'

// 把存储用的快捷键（如 "Ctrl+Alt+KeyA"、"Alt+Space"）转成更易读的中文/符号展示
const HOTKEY_KEY_LABEL: Record<string, string> = {
  Space: 'Space',
  Enter: 'Enter',
  Escape: 'Esc',
  Backspace: 'Backspace',
  Delete: 'Del',
  Tab: 'Tab',
  ArrowUp: '↑',
  ArrowDown: '↓',
  ArrowLeft: '←',
  ArrowRight: '→',
}
const formatHotkey = (s: string): string => {
  if (!s.trim()) return ''
  return s
    .split('+')
    .map((t) => {
      const u = t.trim()
      if (/^Key[A-Z]$/.test(u)) return u.slice(3)
      if (/^Digit\d$/.test(u)) return u.slice(5)
      if (u === 'Super') return 'Win'
      if (u in HOTKEY_KEY_LABEL) return HOTKEY_KEY_LABEL[u]
      return u
    })
    .join('+')
}

interface Props {
  hotkey: string
  recording: boolean
  setRecording: (v: boolean) => void
  onClear: () => void
  /** 应用内快捷键：当前生效的键位表（config.shortcuts，缺省项回落内置默认） */
  shortcuts?: Record<string, string>
  recordingAction?: string | null
  onStartRecordAction: (id: string) => void
  onResetAction: (id: string) => void
  onResetAll: () => void
}

export default function HotkeySection({
  hotkey,
  recording,
  setRecording,
  onClear,
  shortcuts,
  recordingAction,
  onStartRecordAction,
  onResetAction,
  onResetAll,
}: Props) {
  const current = (id: string) => shortcuts?.[id] ?? SHORTCUT_DEFAULTS[id]
  const customized = (id: string) =>
    !!shortcuts?.[id] && shortcuts[id] !== SHORTCUT_DEFAULTS[id]
  return (
    <div className="section">
      <h2>唤起快捷键</h2>
      <div className="field hotkey-field">
        <div
          className={`hotkey-capture ${recording ? 'recording' : ''}`}
          onClick={() => setRecording(true)}
          title="点击后按下要设置的快捷键组合"
        >
          {recording
            ? '请按下快捷键…（Esc 取消）'
            : hotkey
              ? formatHotkey(hotkey)
              : '点击此处设置快捷键'}
        </div>
        {hotkey && !recording && (
          <button className="btn-sm" onClick={onClear}>
            清除
          </button>
        )}
      </div>
      <div className="hint">
        点击上方方框，再按下组合键即可设置（如 Ctrl+Alt+A、F2）。注意 Alt+Space 是
        Windows 系统保留键，不建议使用。
      </div>

      {/* 应用内快捷键：逐项可录制（与唤起热键同款交互），可单项恢复默认 */}
      <div className="field" style={{ marginTop: 12 }}>
        <label>应用内快捷键</label>
        <div className="hotkey-list">
          {Object.keys(SHORTCUT_DEFAULTS).map((id) => (
            <div key={id} className="hotkey-row">
              <span className="hotkey-desc">{SHORTCUT_LABELS[id]}</span>
              <div
                className={`hotkey-capture sm${recordingAction === id ? ' recording' : ''}`}
                title="点击后按下要设置的组合键（Esc 取消）"
                onClick={() => onStartRecordAction(id)}
              >
                {recordingAction === id ? '请按下快捷键…' : formatHotkey(current(id))}
              </div>
              {customized(id) && (
                <button className="btn-sm" title="恢复默认键位" onClick={() => onResetAction(id)}>
                  默认
                </button>
              )}
            </div>
          ))}
          <div className="hint">
            无修饰键的单键（如 Q）在输入框打字时不触发；与唤起热键或其它动作冲突时不会被保存。
            <button className="btn-sm" style={{ marginLeft: 8 }} onClick={onResetAll}>
              全部恢复默认
            </button>
          </div>
        </div>
      </div>
    </div>
  )
}

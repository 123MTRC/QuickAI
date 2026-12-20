// 「窗口行为」区块。
//
// 从 `SettingsView.tsx` 拆出（计划见 `docs/巨石文件拆分计划.md`）。
// 本轮只做搬运：位置变了，逻辑一行未改。

interface Props {
  /** 失焦自动隐藏：点击窗口外时自动收起，按快捷键再次唤出 */
  autoHideOnBlur: boolean
  onChange: (v: boolean) => void
}

export default function BehaviorSection({ autoHideOnBlur, onChange }: Props) {
  return (
    <div className="section">
      <h2>窗口行为</h2>
      <label className="checkline">
        <input
          type="checkbox"
          checked={autoHideOnBlur}
          onChange={(e) => onChange(e.target.checked)}
        />
        <span>失焦自动隐藏（点击窗口外时自动收起，按快捷键再次唤出）</span>
      </label>
    </div>
  )
}

import type { ReactNode } from 'react'

/**
 * 设置面板里的最小字段单元：**label + 控件 + 可选 hint**。
 *
 * 它不含任何业务语义，因此「服务配置 / 公网图床 / 工具」三个模块共用同一份。
 * 抽它的目的不是省多少代码，而是让"一个字段长什么样"只有一处定义——
 * 改样式、加校验、加必填标记都只动这里，不必在三个模块里各改一遍。
 *
 * 注意：这是**原子**（手动传控件），不是渲染器。
 * 数据驱动的渲染（给一个 UiField 就渲染出控件）在 SettingsView 的 renderUiField 里，
 * 它内部会调用本组件。
 */
export function Field({
  label,
  children,
  hint,
  marginTop = 6,
}: {
  label: string
  children: ReactNode
  hint?: ReactNode
  /** 与上一条字段的间距；第一条可传 0 */
  marginTop?: number
}) {
  return (
    <div className="field" style={{ marginTop }}>
      <label>{label}</label>
      {children}
      {hint ? <div className="hint">{hint}</div> : null}
    </div>
  )
}

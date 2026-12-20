import type { ReactNode } from 'react'
import type { SidebarTab } from '../Sidebar'

/**
 * 右侧面板（设置）的分类 id。`SettingsView` 按它决定渲染哪几块。
 *
 * 三个分类共用**同一个** SettingsView 实例（外壳 tab 切换只是换 props，
 * 元素类型与位置不变），所以草稿状态与"本次会话只扫一次插件"都不会被重置。
 */
export type RightGroupId = 'service' | 'tools' | 'general'

/**
 * 右侧面板的三个分类；**顺序即导航顺序**。
 *
 * 早先是 8 个平铺 tab（服务 / 能力 / 图床 / 工具 / 插件 / 快捷键 / 存储 / 行为），
 * 竖向导航里太长；现按语义合并成三类：
 *
 * | tab | 内含 |
 * |---|---|
 * | 服务 | 服务配置、能力分配、图床 |
 * | 工具 | 工具 |
 * | 常规 | 快捷键、数据、窗口行为 |
 *
 * 以后多了再重新规划 —— 改这里一处即可，外壳与状态层都不用动。
 *
 * @param render 由 App 提供：给一个分类 id，画出该分类的内容
 */
export function rightTabs(render: (id: RightGroupId) => ReactNode): SidebarTab[] {
  return [
    { id: 'service', label: '服务', render: () => render('service') },
    { id: 'tools', label: '工具', render: () => render('tools') },
    { id: 'general', label: '常规', render: () => render('general') },
  ]
}

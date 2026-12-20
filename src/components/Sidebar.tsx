import { useEffect, type MouseEvent as ReactMouseEvent, type ReactNode } from 'react'
import { IconPlus } from './icons'
import { setPanelDocked, setWindowLeftEdge, setWindowRightEdge } from '../lib/api'

/** 外壳里的一个 tab：id 用于标识，label 显示在导航上，render 负责画内容 */
export interface SidebarTab {
  id: string
  label: string
  render: () => ReactNode
  /** 导航末尾「＋」的行为；不给就不显示。提示语由外壳拼成"新建{label}" */
  onNew?: () => void
}

/**
 * 面板宽度的默认可调范围（`minPanelWidth` / `maxPanelWidth` 不给时的兜底）。
 *
 * 上下限**由前端外壳独管**：后端 `set_panel_docked` 只做防呆夹取（120–1200），
 * 不再夹 [240,440] —— 右侧设置面板是 440–600，后端夹死会把外扩与最小宽度算小。
 */
export const PANEL_MIN_W = 240
export const PANEL_MAX_W = 440

/**
 * 把宽度夹进 `[min, max]`。
 * 上下限**都由调用方给**：左侧会话面板 240–440 够用，右侧设置面板（服务配置卡片）
 * 要 440–600，写死成一对全局常量会让两边互相绑架。
 */
const clampW = (w: number, min: number, max: number) =>
  Math.min(max, Math.max(min, Math.round(w)))

/**
 * 面板是否可见：常驻态恒可见，抽屉态由开关决定。
 *
 * 这条规则**只有这一处** —— 调用方不必再各自推导一遍。
 */
export const isPanelVisible = (docked: boolean, open: boolean) => docked || open

/**
 * 侧边栏**外壳**：形态与行为都由它承担，不含任何业务。
 *
 * 承担：
 * - 形态：side（左 / 右）、抽屉与常驻两态、宽度、遮罩、tab 栏与内容区
 * - 行为：可见性与遮罩怎么推导、两个把手怎么调宽度、**常驻时怎么通知后端外扩**
 *
 *   左右**对称**，调用方只给语义、不关心方向：
 *
 *   | 把手 | 结果 | 谁不动 |
 *   |---|---|---|
 *   | **外侧**（左面板在左缘、右面板在右缘） | 改**面板自身宽度**，窗口外侧边跟着外移 | 聊天区 |
 *   | **内侧**（分界线） | 只平移窗口那条边，**面板宽度不变、整体被带动** | 分界线跟随鼠标 |
 *
 * 不承担：tab 里画什么（`tabs[].render`），以及 open / docked / width 存在哪（受控）。
 *
 * `variant`：`'tabs'` 横排（左侧沿用）/ `'nav'` 纵向（右侧，条目多时更合适）。
 *
 * 从 `App.tsx` 拆出（计划见 `docs/侧边栏框架与面板窗口方案.md`）。
 */
export default function Sidebar({
  side = 'left',
  variant = 'tabs',
  open,
  docked,
  width,
  windowMinWidth,
  minPanelWidth = PANEL_MIN_W,
  maxPanelWidth = PANEL_MAX_W,
  onWidthChange,
  onWidthCommit,
  onBackdropClick,
  tabs,
  activeTab,
  onTabChange,
  children,
}: {
  side?: 'left' | 'right'
  /** `'tabs'` 横排 / `'nav'` 纵向 */
  variant?: 'tabs' | 'nav'
  /** 抽屉态是否打开（常驻态不看它） */
  open: boolean
  /** 常驻：进入文档流与聊天区并排；否则是盖在聊天区之上的抽屉 */
  docked: boolean
  width: number
  /**
   * **窗口总宽下限**（= 聊天区最小宽度 + 所有常驻面板宽度之和），由 App 算好传进来。
   *
   * 必须是"两侧相加"的总量，不能只算本面板 —— 两侧都常驻时，只算一侧会把聊天区挤到
   * 450 以下。App 才知道另一侧的当前宽度（后端记账在拖动面板宽度后会落后一步），
   * 所以这个数由 App 统一算，外壳只管用。
   */
  windowMinWidth: number
  /** 本面板的最小宽度；默认 `PANEL_MIN_W`。右侧设置面板内容更宽，App 侧给 440 */
  minPanelWidth?: number
  /** 本面板的最大宽度；默认 `PANEL_MAX_W`。右侧给 600 */
  maxPanelWidth?: number
  onWidthChange?: (w: number) => void
  /** 拖动结束（松手）时回调，用于落盘 */
  onWidthCommit?: (w: number) => void
  onBackdropClick?: () => void
  /**
   * tab 列表；给了就由外壳渲染导航与内容区，否则渲染 children。
   *
   * **外壳没有标题栏 / 关闭 / 常驻按钮**——那是早年整屏设置页的遗留，侧边栏不需要：
   * 开关与常驻都由贴边悬浮 dock 管（单击 / 双击 / 右键菜单），抽屉态点遮罩也能收。
   */
  tabs?: SidebarTab[]
  activeTab?: string
  onTabChange?: (id: string) => void
  children?: ReactNode
}) {
  const active = tabs?.find((t) => t.id === activeTab) ?? tabs?.[0]

  // 可见性与遮罩都由外壳推导，调用方只给 open / docked
  const visible = isPanelVisible(docked, open)
  const backdrop = open && !docked

  // 常驻状态变化时通知后端往该侧外扩（后端自己做幂等与记账）。
  // 依赖里刻意不含 width：宽度变化由把手走 resize，不走停靠流程。
  useEffect(() => {
    setPanelDocked(side, docked, width, windowMinWidth).catch(() => {})
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [docked])

  // 左面板：宽度把手在外侧（左缘）、分界线在内侧（右缘）；右面板整体镜像
  const outerEdge = side === 'left' ? 'left' : 'right'
  const innerEdge = side === 'left' ? 'right' : 'left'

  const startResize = (e: ReactMouseEvent, edge: 'outer' | 'inner') => {
    e.preventDefault()
    // 用 screenX（屏幕坐标）而非 clientX：窗口会平移，客户区原点跟着走，
    // clientX 会被动变化而形成正反馈
    const startX = e.screenX
    const startW = width
    let cur = startW
    let lastX = startX

    const move = (ev: MouseEvent) => {
      const dxTotal = ev.screenX - startX
      const dx = ev.screenX - lastX
      lastX = ev.screenX

      // **分界线**：只平移窗口对应那条边，**面板宽度不变、整体被带动**。
      // （这条边同时也是聊天区靠面板那一侧的边界，所以它自然跟随鼠标。）
      if (edge === 'inner') {
        if (dx === 0) return
        // 抽屉态：面板是盖在聊天区之上的图层，两个把手都只改它自己的宽度
        if (!docked) {
          const t = clampW(
            side === 'left' ? startW + dxTotal : startW - dxTotal,
            minPanelWidth,
            maxPanelWidth,
          )
          if (t === cur) return
          cur = t
          onWidthChange?.(t)
          return
        }
        if (side === 'left') {
          setWindowLeftEdge(dx, windowMinWidth).catch(() => {})
        } else {
          setWindowRightEdge(dx, windowMinWidth).catch(() => {})
        }
        return
      }

      // **外侧把手**：改面板宽度，同时平移窗口外侧边 —— 两个动作互相抵消，
      // 于是分界线原地不动、聊天区完全不动。
      const target = clampW(
        side === 'left' ? startW - dxTotal : startW + dxTotal,
        minPanelWidth,
        maxPanelWidth,
      )
      const applied = target - cur
      if (applied === 0) return
      cur = target
      onWidthChange?.(target)
      // 抽屉态：覆盖层改宽度与聊天区无关，不动窗口
      if (!docked) return
      if (side === 'left') {
        // 左扩：窗口宽 +applied、左缘左移 → 分界线不动
        setWindowLeftEdge(-applied, windowMinWidth).catch(() => {})
      } else {
        // 右扩：窗口宽 +applied、位置不动 → 左缘不动
        setWindowRightEdge(applied, windowMinWidth).catch(() => {})
      }
    }
    const up = () => {
      window.removeEventListener('mousemove', move)
      window.removeEventListener('mouseup', up)
      document.body.style.cursor = ''
      document.body.style.userSelect = ''
      onWidthCommit?.(cur)
    }
    window.addEventListener('mousemove', move)
    window.addEventListener('mouseup', up)
    document.body.style.cursor = 'col-resize'
    document.body.style.userSelect = 'none'
  }

  return (
    <>
      {/* 遮罩必须是 sidebar 的**前置兄弟**：它靠 DOM 顺序压在面板之下 */}
      {backdrop ? (
        <div className="sidebar-backdrop show" onClick={onBackdropClick} />
      ) : null}
      <div
        className={`sidebar ${side} ${visible ? '' : 'collapsed'} ${docked ? 'pinned' : ''}`}
        style={{ width }}
      >
        {tabs && active ? (
          <div className="panel-wrap">
            {/* 方向跟着导航形态走：横排 tab → 导航在上、内容在下（column）；
                纵向导航 → 导航在左、内容在右（row）。只写 display:flex 会让
                横排 tab 被塞进左侧一列，变成"导航跑到侧面"。 */}
            <div className={`sidebar-body ${variant === 'nav' ? 'nav-left' : 'nav-top'}`}>
              <div className={`panel-nav ${variant === 'nav' ? 'vertical' : 'horizontal'}`}>
                {tabs.map((t) => (
                  <button
                    key={t.id}
                    className={`nav-item ${t.id === active.id ? 'active' : ''}`}
                    onClick={() => onTabChange?.(t.id)}
                  >
                    {t.label}
                  </button>
                ))}
                {/* 「＋」跟在导航末尾（横排=最右、纵向=最下），行为随**当前** tab 变：
                    点它就是"新建{当前分类}"。没有 onNew 的 tab 不显示。 */}
                {active.onNew ? (
                  <button
                    className="nav-new"
                    title={`新建${active.label}`}
                    aria-label={`新建${active.label}`}
                    onClick={active.onNew}
                  >
                    <IconPlus />
                  </button>
                ) : null}
              </div>
              <div className="panel-content">{active.render()}</div>
            </div>
          </div>
        ) : (
          children
        )}
        {visible ? (
          <>
            <div
              className={`sidebar-resizer ${outerEdge}`}
              title="拖动调整面板宽度"
              onMouseDown={(e) => startResize(e, 'outer')}
            />
            <div
              className={`sidebar-resizer ${innerEdge}`}
              title="拖动调整聊天区宽度"
              onMouseDown={(e) => startResize(e, 'inner')}
            />
          </>
        ) : null}
      </div>
    </>
  )
}

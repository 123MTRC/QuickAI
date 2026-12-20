import {
  useEffect,
  useRef,
  useState,
  type CSSProperties,
  type MouseEvent as ReactMouseEvent,
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
} from 'react'
import type { SidebarFloat } from '../lib/api'
import { IconMessage, IconPin, IconSettings } from './icons'

/** 一侧面板的操作集合 */
type PanelOps = {
  open: boolean
  pinned: boolean
  toggle: () => void
  /** 收起抽屉（不管当前开没开）—— "常驻时单击"要连面板一起收掉 */
  hide: () => void
  pin: () => void
  unpin: () => void
}

/**
 * 一个显式按钮的规格。
 *
 * 用**图标**（`icon`）作主体，`label` 仍保留，只作 hover 提示与 aria-label ——
 * 语义不再靠"排在第几个"表达，所以顺序可以随意调整、也可以往下加。
 *
 * 点击行为**不在**这里写：每个按钮只认自己那一份 `PanelOps`，单击 / 双击怎么解释
 * 由外壳的 `onActionClick` 统一负责 —— 新增按钮只要给 `panel`，行为就与现有按钮一致。
 */
type ActionSpec = {
  key: 'left' | 'right'
  label: string
  icon?: ReactNode
  panel: PanelOps
}

type Props = {
  /** 左侧（会话 / 提示词 / 技能） */
  open: boolean
  pinned: boolean
  tab: 'conv' | 'prompt' | 'skill' | 'ws'
  sidebarWidth: number
  onToggle: () => void
  /** 直接收起（外壳"常驻时单击"用，App 侧只管把 open 置 false） */
  onHide: () => void
  onPin: () => void
  onUnpin: () => void
  onTabChange: (t: 'conv' | 'prompt' | 'skill' | 'ws') => void
  onNewConversation: () => void
  onNewPrompt: () => void
  /** 右侧（设置） */
  rightOpen: boolean
  rightPinned: boolean
  rightWidth: number
  onToggleRight: () => void
  onHideRight: () => void
  onPinRight: () => void
  onUnpinRight: () => void
  /** 吸附位置：side = 贴哪条边，vy = 安全区内的垂直比例 */
  pos: SidebarFloat
  onPosChange: (p: SidebarFloat) => void
}

// 竖向排列：按钮自上而下堆叠（细线永远在最外侧贴着窗口边）。
// 于是 dock **宽度恒定**（细线 12 + 间隙 2 + 按钮 28），以后新增面板按钮只长高、不变宽。
const GRIP_W = 12
const BTN = 28
const BTN_GAP = 2
const DOCK_GAP = 2
const DOCK_W = GRIP_W + DOCK_GAP + BTN
/** dock 高度由按钮个数推出，加按钮不用再改常量 */
const dockH = (n: number) => n * BTN + (n - 1) * BTN_GAP
const MARGIN = 8
// 拖动小于该位移（px）视为点击，超过才判定为 reposition
const CLICK_THRESHOLD = 5
// 安全区：顶部避开标题栏、底部避开输入栏/发送区；数值与 CSS 中对应高度保持一致
const TITLE_H = 36
const COMPOSER_H = 56
const GAP = 12
// 鼠标进入 dock 矩形该距离内才"浮现"按钮 —— 平时只是一条贴边细线，几乎不遮挡。
// 按"点到矩形的距离"判定（矩形内为 0），dock 变高变大也不用改这个数
const NEAR_DIST = 28
// 两次点击间隔小于它才算双击（双击 = 常驻显示）。
// 同侧面板一展开，dock 会按 anchorLeft 整块平移到面板外侧 —— 若不把这 320ms 内的
// 位置钉住，第一下点击就会把按钮从鼠标底下挪走，第二下落空，双击永远接不到。
const DOUBLE_MS = 320

type MenuItem = {
  key: string
  label: string
  icon?: ReactNode
  disabled?: boolean
  sepBefore?: boolean
  /** 分组标题（不可点击） */
  header?: boolean
  run: () => void
}

/** 计算可用垂直安全区（顶部留标题栏，底部留输入栏），并做极小窗兜底 */
function safeBand(vh: number, h: number) {
  const top = TITLE_H + GAP
  const bottom = Math.max(top + h, vh - COMPOSER_H - GAP)
  return { top, bottom, band: bottom - top - h }
}

/** 垂直像素：按比例 vy 落在安全区内；安全区塌缩时退回居中 */
function anchorTop(pos: SidebarFloat, vh: number, h: number) {
  const { top, band } = safeBand(vh, h)
  if (band <= 0) return Math.max(GAP, (vh - h) / 2)
  return top + pos.vy * band
}

/**
 * 水平像素：贴左 / 贴右。
 * **同侧**面板打开时把 dock 移到面板之外并夹在屏内，避免被面板盖住。
 */
function anchorLeft(
  pos: SidebarFloat,
  vw: number,
  sideOpen: boolean,
  sideWidth: number,
): number {
  if (pos.side === 'left') {
    return sideOpen ? Math.min(sideWidth + MARGIN, vw - DOCK_W - MARGIN) : MARGIN
  }
  return sideOpen ? Math.max(MARGIN, vw - sideWidth - DOCK_W - MARGIN) : vw - DOCK_W - MARGIN
}

export default function FloatSidebarToggle({
  open,
  pinned,
  tab,
  sidebarWidth,
  onToggle,
  onHide,
  onPin,
  onUnpin,
  onTabChange,
  onNewConversation,
  onNewPrompt,
  rightOpen,
  rightPinned,
  rightWidth,
  onToggleRight,
  onHideRight,
  onPinRight,
  onUnpinRight,
  pos,
  onPosChange,
}: Props) {
  const ref = useRef<HTMLDivElement>(null)
  const menuRef = useRef<HTMLDivElement>(null)
  const [drag, setDrag] = useState<{ left: number; top: number } | null>(null)
  const [menu, setMenu] = useState<{ x: number; y: number } | null>(null)
  const [near, setNear] = useState(false)
  const start = useRef<{ px: number; py: number; ox: number; oy: number; moved: number } | null>(
    null,
  )
  // 双击判定：记下本串点击中"第一次"点击的时间与当时的常驻状态
  const clickSeq = useRef<{ at: number; wasPinned: boolean } | null>(null)
  // 点击后临时"钉住"的位置：见 freezeDock
  const [anchorLock, setAnchorLock] = useState<{ left: number; top: number } | null>(null)
  const lockTimer = useRef<number | null>(null)
  // 监听窗口尺寸：缩放时按比例重排，位置不存像素、零漂移
  const [size, setSize] = useState({ w: window.innerWidth, h: window.innerHeight })

  useEffect(() => {
    const onResize = () => setSize({ w: window.innerWidth, h: window.innerHeight })
    window.addEventListener('resize', onResize)
    return () => window.removeEventListener('resize', onResize)
  }, [])

  // 靠近检测：鼠标进入半径才浮现两个按钮。
  // 用 document 上的 mousemove 而不是透明覆盖层 —— 覆盖层会吞掉点击。
  useEffect(() => {
    const onMove = (e: MouseEvent) => {
      const el = ref.current
      if (!el) return
      // 点到矩形的距离（落在矩形内即为 0）：dock 竖向变高后无需再调半径
      const r = el.getBoundingClientRect()
      const dx = Math.max(r.left - e.clientX, 0, e.clientX - r.right)
      const dy = Math.max(r.top - e.clientY, 0, e.clientY - r.bottom)
      setNear(Math.hypot(dx, dy) < NEAR_DIST)
    }
    document.addEventListener('mousemove', onMove)
    return () => document.removeEventListener('mousemove', onMove)
  }, [])

  // 菜单打开时：点击菜单外部 / 按 Esc 关闭
  useEffect(() => {
    if (!menu) return
    const onDown = (e: MouseEvent) => {
      if (menuRef.current && !menuRef.current.contains(e.target as Node)) setMenu(null)
    }
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setMenu(null)
    }
    document.addEventListener('mousedown', onDown)
    document.addEventListener('keydown', onKey)
    return () => {
      document.removeEventListener('mousedown', onDown)
      document.removeEventListener('keydown', onKey)
    }
  }, [menu])

  // 折叠态（由父级 !collapsed 控制是否渲染）不在此处理。

  const vw = size.w
  const vh = size.h
  const isLeft = pos.side === 'left'

  const left: PanelOps = {
    open,
    pinned,
    toggle: onToggle,
    hide: onHide,
    pin: onPin,
    unpin: onUnpin,
  }
  const right: PanelOps = {
    open: rightOpen,
    pinned: rightPinned,
    toggle: onToggleRight,
    hide: onHideRight,
    pin: onPinRight,
    unpin: onUnpinRight,
  }

  // 两个显式按钮：**自上而下竖排**，语义由图标给出（不再靠"排左还是排右"），
  // 与 dock 贴在窗口哪一条边无关，于是两个面板随时都能各自开关。
  // 点击行为一律走 onActionClick —— 这里只负责"哪个按钮管哪一侧"。
  const actions: ActionSpec[] = [
    { key: 'left', label: '会话', icon: <IconMessage />, panel: left },
    { key: 'right', label: '设置', icon: <IconSettings />, panel: right },
  ]
  const h = dockH(actions.length)

  const baseLeft = anchorLeft(
    pos,
    vw,
    isLeft ? left.open || left.pinned : right.open || right.pinned,
    isLeft ? sidebarWidth : rightWidth,
  )
  const baseTop = anchorTop(pos, vh, h)
  // 优先级：手动拖动 > 点击后临时钉住 > 自动定位
  const style: CSSProperties = drag
    ? { left: drag.left, top: drag.top, width: DOCK_W, height: h }
    : anchorLock
      ? { left: anchorLock.left, top: anchorLock.top, width: DOCK_W, height: h }
      : { left: baseLeft, top: baseTop, width: DOCK_W, height: h }

  useEffect(
    () => () => {
      if (lockTimer.current) window.clearTimeout(lockTimer.current)
    },
    [],
  )

  const releaseLock = () => {
    if (lockTimer.current) {
      window.clearTimeout(lockTimer.current)
      lockTimer.current = null
    }
    setAnchorLock(null)
  }

  /**
   * 面板按钮点击后把 dock **钉在当前位置** `DOUBLE_MS`。
   *
   * 同侧面板一展开 / 常驻，dock 就要按 `anchorLeft` 整块平移到面板外侧，
   * 按钮等于从鼠标底下溜走 —— 双击的第二下必然落空。
   * （实测"会话按钮双击无法常驻"就是这个：dock 贴左时点会话会触发位移、
   * 点设置不会，所以只有会话坏。）钉住期间第二下仍落在同一个按钮上，双击成立；
   * 超时后自动回到自动定位。
   */
  const freezeDock = () => {
    const el = ref.current
    if (!el) return
    const r = el.getBoundingClientRect()
    setAnchorLock({ left: r.left, top: r.top })
    if (lockTimer.current) window.clearTimeout(lockTimer.current)
    lockTimer.current = window.setTimeout(() => {
      lockTimer.current = null
      setAnchorLock(null)
    }, DOUBLE_MS)
  }

  // 拖动手柄（细线）专用：点击/拖动只发生在它上面，两个按钮只管点击，职责不打架
  const onPointerDown = (e: ReactPointerEvent) => {
    // 手动拖动优先：立刻解除钉住，免得松手后被旧位置拽回去
    releaseLock()
    if (e.button !== 0) return
    const r = ref.current?.getBoundingClientRect()
    if (!r) return
    start.current = { px: e.clientX, py: e.clientY, ox: r.left, oy: r.top, moved: 0 }
    e.currentTarget.setPointerCapture(e.pointerId)
    setDrag({ left: r.left, top: r.top })
  }

  const onPointerMove = (e: ReactPointerEvent) => {
    const s = start.current
    if (!s || !drag) return
    const dx = e.clientX - s.px
    const dy = e.clientY - s.py
    s.moved = Math.max(s.moved, Math.abs(dx) + Math.abs(dy))
    setDrag({ left: s.ox + dx, top: s.oy + dy })
  }

  const onPointerUp = () => {
    const s = start.current
    start.current = null
    if (!s || s.moved < CLICK_THRESHOLD) {
      setDrag(null)
      return
    }
    const leftPx = drag?.left ?? baseLeft
    const top = drag?.top ?? baseTop
    // 水平：按中心 x 判左/右（与窗口尺寸无关）
    const side = leftPx + DOCK_W / 2 < vw / 2 ? 'left' : 'right'
    // 垂直：把释放点钳进安全区后换算成比例 vy
    const { top: sTop, bottom: sBottom, band } = safeBand(vh, h)
    const clampedTop = Math.min(sBottom - h, Math.max(sTop, top))
    const vy = band > 0 ? (clampedTop - sTop) / band : 0.5
    setDrag(null)
    onPosChange({ side, vy })
  }

  const onContextMenu = (e: ReactMouseEvent) => {
    e.preventDefault()
    setMenu({ x: e.clientX, y: e.clientY })
  }

  /**
   * 面板按钮的**点击语义**（全 dock 只有这一处，两个按钮与以后新增的按钮共用）：
   *
   * | 操作 | 面板当前不可见 | 抽屉态可见 | 常驻 |
   * |---|---|---|---|
   * | **单击** | 展开 | 收起 | 取消常驻 + 收起 |
   * | **双击** | 常驻显示 | 常驻显示 | 不动（见下） |
   *
   * 单击只做一件事：把按钮的"亮/不亮"翻过来（亮 = 面板看得见）。
   *
   * 双击靠 `e.detail >= 2`（同一串点击的第二次）识别。若这一串的第一次点击已经把
   * **常驻**取消了（即当时是常驻态），双击就不再重新常驻 —— 否则"双击取消常驻"
   * 会立刻被自己重新常驻，表现为原地打转。
   */
  const onActionClick = (e: ReactMouseEvent, p: PanelOps) => {
    const now = Date.now()
    const prev = clickSeq.current
    if (prev && e.detail >= 2 && now - prev.at < DOUBLE_MS) {
      clickSeq.current = null
      releaseLock() // 双击已成立，别再钉着，让 dock 立刻回到自动定位
      if (!prev.wasPinned) p.pin()
      return
    }
    clickSeq.current = { at: now, wasPinned: p.pinned }
    // 先钉住再动手：接下来的动作很可能让 dock 平移，按钮一旦挪走就没有第二下了
    freezeDock()
    if (p.pinned) {
      p.unpin()
      p.hide()
    } else {
      p.toggle()
    }
  }

  // 右键菜单：**结构固定** —— 条目与顺序恒定（与展开 / 未展开 / 常驻、与 dock 贴哪边
  // 都无关），状态只改文案与可用态。以前常驻态会少一项、组顺序还随 dock 换边翻转，
  // 同一项在不同状态下位置不一样，极易点错。
  const panelItems = (name: string, p: PanelOps, sep: boolean): MenuItem[] => [
    { key: `${name}-h`, label: name, header: true, sepBefore: sep, run: () => {} },
    {
      key: `${name}-toggle`,
      label: p.pinned ? '收起（先取消常驻）' : p.open ? '收起' : '展开',
      disabled: p.pinned,
      run: p.toggle,
    },
    {
      key: `${name}-pin`,
      label: p.pinned ? '取消常驻' : '常驻显示',
      icon: <IconPin />,
      run: p.pinned ? p.unpin : p.pin,
    },
  ]

  // 左侧面板专属：切换分页与新建（不管 dock 在哪边都能操作）
  const leftExtras: MenuItem[] = [
    {
      key: 'tab-conv',
      label: '切到「对话」',
      sepBefore: true,
      run: () => onTabChange('conv'),
      disabled: tab === 'conv' && (open || pinned),
    },
    {
      key: 'tab-prompt',
      label: '切到「提示词」',
      run: () => onTabChange('prompt'),
      disabled: tab === 'prompt' && (open || pinned),
    },
    {
      key: 'tab-skill',
      label: '切到「技能」',
      run: () => onTabChange('skill'),
      disabled: tab === 'skill' && (open || pinned),
    },
    {
      key: 'tab-ws',
      label: '切到「工作空间」',
      run: () => onTabChange('ws'),
      disabled: tab === 'ws' && (open || pinned),
    },
    { key: 'new-conv', label: '新建对话', sepBefore: true, run: onNewConversation },
    { key: 'new-prompt', label: '新建提示词', run: onNewPrompt },
  ]

  // 顺序：**两个面板组在前**（顺序 = 按钮的竖排顺序：会话 → 设置），
  // 会话面板的专属操作（切分页 / 新建）统一压在最后，不再插在两组中间。
  const items: MenuItem[] = [
    ...panelItems('会话面板', left, false),
    ...panelItems('设置面板', right, true),
    ...leftExtras,
  ]

  // 菜单定位：以光标为锚，夹在视口内避免溢出
  const MENU_W = 176
  const MENU_H = items.length * 32 + 8
  const menuStyle: CSSProperties = menu
    ? {
        left: Math.min(menu.x, vw - MENU_W - 8),
        top: Math.min(menu.y, vh - MENU_H - 8),
      }
    : { display: 'none' }

  return (
    <>
      <div
        ref={ref}
        className={`float-dock ${pos.side} ${near ? 'near' : ''} ${drag ? 'dragging' : ''}`}
        style={style}
        onContextMenu={onContextMenu}
      >
        {/* 细线：贴边、常驻，兼作拖动手柄（移动位置 / 换边） */}
        <button
          className="float-grip"
          title="拖动可换边 / 移动位置；右键：更多操作"
          onPointerDown={onPointerDown}
          onPointerMove={onPointerMove}
          onPointerUp={onPointerUp}
          onDragStart={(e) => e.preventDefault()}
        >
          <span className="bar" />
        </button>

        {/* 按钮竖排：靠近才浮现；单击 / 双击的语义统一走 onActionClick */}
        <div className="float-btns">
          {actions.map((a) => {
            const p = a.panel
            const visible = p.open || p.pinned
            return (
              <button
                key={a.key}
                className={`float-act ${visible ? 'active' : ''}`}
                title={
                  p.pinned
                    ? `${a.label}面板（已常驻）：单击取消常驻`
                    : `${a.label}面板：单击${visible ? '收起' : '展开'}，双击常驻`
                }
                aria-label={a.label}
                onClick={(e) => onActionClick(e, p)}
              >
                {a.icon ?? a.label}
              </button>
            )
          })}
        </div>
      </div>

      {menu && (
        <div className="float-menu" style={menuStyle} ref={menuRef}>
          {items.map((it) =>
            it.header ? (
              <div key={it.key}>
                {it.sepBefore && <div className="float-menu-sep" />}
                <div className="float-menu-header">{it.label}</div>
              </div>
            ) : (
              <div key={it.key}>
                {it.sepBefore && <div className="float-menu-sep" />}
                <button
                  className="float-menu-item"
                  disabled={it.disabled}
                  onClick={() => {
                    it.run()
                    setMenu(null)
                  }}
                >
                  {it.icon && <span className="ico">{it.icon}</span>}
                  <span>{it.label}</span>
                </button>
              </div>
            ),
          )}
        </div>
      )}
    </>
  )
}

import { useEffect, useRef, useState } from 'react'
import {
  getCurrentWindow,
  LogicalSize,
  PhysicalSize,
} from '@tauri-apps/api/window'
import {
  createConversation,
  getConfig,
  listConversations,
  currentSlot,
  newPromptTemplate,
  openLogWindow,
  saveConfig,
  saveWorkspaces,
  setAlwaysOnTop,
  hideWindow,
  getPluginStatus,
  onPluginStatus,
  paramsKeyForMode,
  listSkills,
  listPrompts,
  setWindowMinWidth,
  // 加别名：本地的保存函数也叫 saveSkills / savePrompts，避免同名冲突
  saveSkills as saveSkillsCmd,
  savePrompts as savePromptsCmd,
  type AppConfig,
  type CapKey,
  type CmdMode,
  type Conversation,
  type PluginStatus,
  type PromptTemplate,
  type SidebarFloat,
  type Skill,
} from './lib/api'
import { notifyError } from './lib/notify'
import { SHORTCUT_DEFAULTS } from './lib/api'
import { onDone, onError, onChildState } from './lib/api'
import { open as openFileDialog } from '@tauri-apps/plugin-dialog'
import ChatView from './components/ChatView'
import ToastHost from './components/ToastHost'
import SettingsView from './components/SettingsView'
import ConversationPanel from './components/ConversationPanel'
import WorkspacePanel from './components/WorkspacePanel'
import Sidebar, { isPanelVisible, type SidebarTab } from './components/Sidebar'
import FloatSidebarToggle from './components/FloatSidebarToggle'
import { rightTabs, type RightGroupId } from './components/settings/rightTabs'
import {
  IconPin,
  IconCollapseUp,
  IconMinimize,
  IconMaximize,
  IconRestore,
  IconX,
} from './components/icons'

/**
 * 聊天区的最小宽度（逻辑像素）。再窄就没法正常看消息了。
 * 拖动"侧边栏与聊天区的分界线"时按它 clamp —— 窗口总宽下限 = 本值 + 侧边栏宽度。
 */
const MIN_CHAT_WIDTH = 450

/**
 * 右侧面板（设置）的宽度：默认 440 = 下限，上限 600。
 * 440 是"服务配置卡片 + 64px 导航"能正常展开的宽度，再窄卡片就挤了。
 */
const RIGHT_WIDTH = 440
const RIGHT_MIN_W = 440
const RIGHT_MAX_W = 600

export default function App() {
  const [sidebarOpen, setSidebarOpen] = useState(false)
  const [sidebarTab, setSidebarTab] = useState<'conv' | 'prompt' | 'skill' | 'ws'>('conv')
  const [pinned, setPinned] = useState(false)
  const [config, setConfig] = useState<AppConfig | null>(null)
  const [convs, setConvs] = useState<Conversation[]>([])
  const [currentId, setCurrentId] = useState<string | null>(null)
  const [alwaysOnTop, setAlwaysOnTopState] = useState(false)
  const [maximized, setMaximized] = useState(false)
  const [sidebarWidth, setSidebarWidth] = useState(300)
  // 右侧面板（设置）
  const [rightOpen, setRightOpen] = useState(false)
  const [rightTab, setRightTab] = useState<string>('service')
  const [rightWidth, setRightWidth] = useState(RIGHT_WIDTH)
  const [rightPinned, setRightPinned] = useState(false)
  const [floatPos, setFloatPos] = useState<SidebarFloat>({ side: 'left', vy: 0.5 })
  const [collapsed, setCollapsed] = useState(false)

  // 应用内快捷键（应用内快捷键设计）：键位可自定义（config.shortcuts，缺省
  // SHORTCUT_DEFAULTS）。匹配按 e.code 归一（与录制格式一致）。折叠态（mini 窗）
  // 全部忽略；无修饰键的单键在输入类元素聚焦时不触发（组合键照常）。
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (collapsedRef.current) return
      const cfg = configRef.current
      if (!cfg) return
      const table = { ...SHORTCUT_DEFAULTS, ...(cfg.shortcuts ?? {}) }
      const mods: string[] = []
      if (e.ctrlKey) mods.push('Ctrl')
      if (e.altKey) mods.push('Alt')
      if (e.shiftKey) mods.push('Shift')
      if (e.metaKey) mods.push('Super')
      const pressed = [...mods, e.code].join('+')
      const action = Object.entries(table).find(([, combo]) => combo === pressed)?.[0]
      if (!action) return
      const el = e.target as HTMLElement | null
      const typing =
        !!el && (el.tagName === 'INPUT' || el.tagName === 'TEXTAREA' || el.isContentEditable)
      if (typing && mods.length === 0) return
      e.preventDefault()
      switch (action) {
        case 'panel_left':
          setSidebarOpen((v) => !v)
          break
        case 'panel_right':
          setRightOpen((v) => !v)
          break
        case 'pin_left':
          setPinned((v) => !v)
          break
        case 'pin_right':
          setRightPinned((v) => !v)
          break
        case 'tab_conv':
          setSidebarOpen(true)
          setSidebarTab('conv')
          break
        case 'tab_prompt':
          setSidebarOpen(true)
          setSidebarTab('prompt')
          break
        case 'tab_skill':
          setSidebarOpen(true)
          setSidebarTab('skill')
          break
        case 'tab_ws':
          setSidebarOpen(true)
          setSidebarTab('ws')
          break
        case 'tab_service':
          setRightOpen(true)
          setRightTab('service')
          break
        case 'tab_tools':
          setRightOpen(true)
          setRightTab('tools')
          break
        case 'tab_general':
          setRightOpen(true)
          setRightTab('general')
          break
      }
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  // 插件运行/就绪状态：由后端事件 plugin://status 实时驱动，设置页据此显示，
  // 不依赖「进设置才扫」。扫描插件目录仍每会话只一次（见 SettingsView）。
  const [pluginStatus, setPluginStatus] = useState<PluginStatus[]>([])
  // 技能库 / 提示词库：用户内容，按条目存成独立文件（不在 config.json），单独读写
  const [skills, setSkills] = useState<Skill[]>([])
  const [prompts, setPrompts] = useState<PromptTemplate[]>([])
  const collapsedRef = useRef(false)
  collapsedRef.current = collapsed
  // 左侧导航末尾「＋」的动作：由 ConversationPanel 注册（见 renderLeft），外壳点它时转调
  const leftNewRef = useRef<(() => void) | null>(null)

  // 折叠态目标尺寸：仅输入 + 输出两行（默认最小尺寸 350x150，不记录、不沿用正常窗口大小）
  const MINI_W = 350
  const MINI_H = 150
  // 折叠态最小尺寸下限（允许自由缩放，但给一个合理地板，避免缩没）
  const MINI_MIN_W = 350
  const MINI_MIN_H = 150
  // 最新 config 引用 + 主窗口几何内存镜像（resize/move 时更新，展开时读取，避免读到旧 config）
  const configRef = useRef<AppConfig | null>(null)
  configRef.current = config
  const geoRef = useRef<{ main?: { w: number; h: number } }>({})
  const geoSaveTimer = useRef<number | null>(null)
  const geometryUnlisten = useRef<{ r?: () => void; m?: () => void }>({})
  // 主窗口"目标"尺寸（逻辑像素）：展开还原时直接用它，不在折叠时读回 OS，
  // 否则 OS 报告的尺寸（含缩放/边框）会被反复存盘→再 setSize，几何级数放大
  // 单位：物理像素（与保存/还原一致，精确、无缩放换算误差）
  const mainSizeRef = useRef<{ w: number; h: number } | null>(null)
  // 折叠小窗尺寸（仅本次会话内记忆，不写盘）：重启后首次折叠回到默认最小态，
  // 会话内拉伸后记住，后续折叠沿用；退出重启即失效回到默认。单位同主窗（物理像素）
  const miniSizeRef = useRef<{ w: number; h: number } | null>(null)
  // 折叠/展开期间屏蔽 onResized 的自动存盘（由显式 doGeoSave(forceSize) 负责），杜绝读回反馈
  const suppressGeoRef = useRef(false)

  useEffect(() => {
    ;(async () => {
      const cfg = await getConfig()
      setConfig(cfg)
      // 内容库不在 config 里：单独读（对话走后端，技能/提示词走文件库）
      setSkills((await listSkills().catch(() => [])) ?? [])
      setPrompts((await listPrompts().catch(() => [])) ?? [])
      setAlwaysOnTopState(cfg.always_on_top)
      setPinned(cfg.pinned)
      const sw = cfg.sidebar_w ?? 300
      setSidebarWidth(sw)
      // 右侧面板（设置）同样从配置恢复：常驻态与宽度都要，重启后才是上次的样子
      setRightPinned(cfg.right_pinned ?? false)
      // 旧配置里可能存着区间外的值（如 360），读回来先夹进 [440, 600]
      setRightWidth(
        Math.min(RIGHT_MAX_W, Math.max(RIGHT_MIN_W, cfg.right_w ?? RIGHT_WIDTH)),
      )
      // 窗口最小宽度与外扩由外壳在挂载时通知后端（Rust 侧 setup 只知道固定的 360，
      // 不知道"聊天区最小多少"这个产品决策）
      // side 收窄成 'left' | 'right'：Rust 只会发这两个值，这里归一一次，
      // 顺手挡掉历史配置里可能出现的其它字符串
      const sf = cfg.sidebar_float
      setFloatPos(sf ? { side: sf.side === 'right' ? 'right' : 'left', vy: sf.vy } : { side: 'left', vy: 0.5 })
      // 重启一律以主窗口形态启动（忽略上次关闭时的折叠状态），对应 Rust 侧启动还原也始终按主窗几何
      setCollapsed(false)
      // 启动后短暂屏蔽几何自动存盘：等 Rust 延迟还原(set_size/set_position)触发的
      // onResized/onMoved 过去，否则会把“还原后的 OS 读回尺寸(含边框/缩放误差)”又写回配置，
      // 下次启动窗口逐次变大
      suppressGeoRef.current = true
      window.setTimeout(() => {
        suppressGeoRef.current = false
      }, 900)
      // 主窗口目标尺寸记住（逻辑像素），展开时直接还原，不读回 OS；
      // win_x/win_y 为主窗与折叠小窗共用位置，由 Rust 还原时设置
      if (cfg.win_w != null && cfg.win_h != null) {
        geoRef.current.main = { w: cfg.win_w, h: cfg.win_h }
        mainSizeRef.current = { w: cfg.win_w, h: cfg.win_h }
      }
      // 窗口几何（尺寸/位置/折叠/常驻）的还原放在 Rust 侧 setup 之后延迟应用，
      // 避免前端在窗口就绪前 setSize/setPosition 被忽略；前端只负责运行中的切换。
      let list = await listConversations()
      if (list.length === 0) {
        await createConversation()
        list = await listConversations()
      }
      setConvs(list)
      setCurrentId(list[0]?.id ?? null)
    })().catch((e) => console.error(e))
  }, [])

  // 订阅后端插件状态事件：懒启动 / 手动启停 / 扫描都会推 plugin://status。
  // 同时做一次初始拉取，保证首次进入设置前状态已就绪。
  useEffect(() => {
    let unlisten: (() => void) | undefined
    getPluginStatus().then(setPluginStatus).catch(() => {})
    onPluginStatus(setPluginStatus)
      .then((u) => {
        unlisten = u
      })
      .catch(() => {})
    return () => unlisten?.()
  }, [])

  // 拉取会话列表后保证 currentId 始终有效：删除最后一个会话时自动新建一个，
  // 避免出现"列表为空 + currentId 指向已删会话"而卡在"加载中"。
  // 全局事件订阅（§16.3）：App 级订阅，不随 ChatView 卸载断开——
  // 切换会话后生成完成/子任务状态变化仍触发刷新，切回来即见最新结果
  useEffect(() => {
    const unsubs: Array<() => void> = []
    onDone(() => refreshRef.current?.()).then?.((f) => f && unsubs.push(f))
    onError(() => refreshRef.current?.()).then?.((f) => f && unsubs.push(f))
    onChildState(() => refreshRef.current?.()).then?.((f) => f && unsubs.push(f))
    return () => unsubs.forEach((f) => f())
  }, [])
  const refreshRef = useRef<(() => void) | null>(null)

  const refresh = async () => {
    refreshRef.current = refresh
    try {
      let list = await listConversations()
      if (list.length === 0) {
        await createConversation()
        list = await listConversations()
      }
      setConvs(list)
      setCurrentId((prev) =>
        prev && list.some((c) => c.id === prev) ? prev : list[0]?.id ?? null,
      )
    } catch (e) {
      console.error(e)
    }
  }

  const current = convs.find((c) => c.id === currentId) ?? null

  // 自定义标题栏的窗口控制按钮（decorations:false，原生按钮已去掉）
  const win = getCurrentWindow()
  const minimizeWin = () => win.minimize().catch((e) => console.error(e))
  // 以窗口的真实状态为准（系统快捷键/双击标题栏也会改变最大化），不再靠本地布尔翻转，
  // 否则图标与实际状态可能对不上，表现为"点了没反应"
  const toggleMaxWin = async () => {
    try {
      await win.toggleMaximize()
      setMaximized(await win.isMaximized())
    } catch (e) {
      console.error(e)
    }
  }
  const closeWin = () => hideWindow().catch((e) => console.error(e))

  // 只记录主窗口几何（尺寸 + 位置，物理像素）。折叠态为固定默认最小尺寸、不记录尺寸，只更新位置
  // （主窗与折叠小窗共用同一位置）。折叠/展开期间会被 suppressGeoRef 屏蔽。
  // 关键：移动窗口(fromMove)时尺寸其实没变，用已知目标值（mainSizeRef）存盘，
  // 绝不读回 OS outerSize，避免"每次移动都变大一点"的反馈放大。
  // 只有真实缩放(onResized)才读 OS（那是用户主动改变的尺寸）。
  const scheduleGeoSave = (fromMove?: boolean) => {
    if (suppressGeoRef.current) return
    if (geoSaveTimer.current) window.clearTimeout(geoSaveTimer.current)
    geoSaveTimer.current = window.setTimeout(() => {
      const isCollapsed = collapsedRef.current
      if (fromMove) {
        // 移动不读 OS 尺寸，直接以已知目标值存盘，杜绝逐次放大
        const ref = isCollapsed ? miniSizeRef.current : mainSizeRef.current
        if (ref) {
          doGeoSave(isCollapsed, { w: ref.w, h: ref.h })
          return
        }
      }
      doGeoSave(isCollapsed)
    }, 250)
  }
  // 尺寸一律以【物理像素】为单位保存与还原：set_size(PhysicalSize) 是精确的，
  // 而 set_size(LogicalSize) 要经 round(逻辑×缩放) 再读回除缩放取整，分数缩放下不是"不动点"
  // （如 175% 时存 902→渲染 903→再存 903 才稳定），表现为"一缩放、重启就变大一点"。
  const doGeoSave = async (collapsedOverride?: boolean, forceSize?: { w: number; h: number }) => {
    geoSaveTimer.current = null
    const c = configRef.current
    if (!c) return
    const isCollapsed = collapsedOverride ?? collapsedRef.current
    // 最大化时 OS 报的是屏幕尺寸，不是"用户想要的窗口尺寸"：存盘会导致下次启动直接开成
    // 最大化尺寸、且取消最大化后尺寸也不对（表现为最大化功能异常），故最大化时不记尺寸。
    // 取不到最大化状态时按"未最大化"处理，绝不能因此中断几何保存。
    const isMax = await win.isMaximized().catch(() => false)
    // 最小化时 OS 报的是**最小化后的尺寸**（实测 144x19），不是"用户想要的窗口尺寸"。
    // 最小化会触发 onResized，若照单全收就会把这个毒值写进 win_w/win_h：
    // 下次启动忠实还原成 144x19，表现为"窗口只剩一条标题栏"——
    // 而且必须到**下次启动**才暴露，所以多年来一直被当成"偶发、不能稳定复现"。
    const isMin = await win.isMinimized().catch(() => false)
    let w = 0
    let h = 0
    if (forceSize) {
      w = forceSize.w
      h = forceSize.h
    } else {
      // 关键：set_size 设置的是**内部（客户区）尺寸**，所以这里必须读 innerSize 与之对应。
      // 若读 outerSize（含窗口边框/阴影，实测比内部大约大 16x9），每次"缩放→重启"都会把
      // 这个固定差值累加一次，表现为尺寸莫名变大。单位用物理像素，不做任何换算。
      const s = await win.innerSize()
      w = s.width as number
      h = s.height as number
    }
    const p = await win.outerPosition()
    const px = p.x as number
    const py = p.y as number
    // 位置主窗/小窗共用，始终记录；但窗口被最小化/隐藏时 OS 会回报 (-32000,-32000)
    // 这类屏幕外哨兵坐标，若存盘并在下次启动 set_position，窗口就跑到屏幕外"消失"，故跳过。
    const patch: Partial<AppConfig> = {}
    if (px > -30000 && py > -30000) {
      patch.win_x = px
      patch.win_y = py
    }
    // 最大化时不记录任何尺寸（屏幕尺寸不是用户的窗口尺寸）；最小化时同理（见上方 isMin）
    if (!isMax && !isMin) {
      // 兜底：明显小于窗口最小尺寸（360x400 逻辑）的测量值一律视为异常，不写盘。
      // 宁可沿用上次记住的尺寸，也绝不能把毒值存进配置——存进去只能等下次启动才发现。
      const sane = w >= 300 && h >= 250
      if (!sane) {
        console.warn('[geo] 忽略异常窗口尺寸', w, h)
      } else if (!isCollapsed) {
        // 主窗尺寸写盘（物理像素）；折叠态尺寸只记在会话内（miniSizeRef），不写盘：
        // 退出重启后首次折叠回到默认最小态，会话内拉伸后沿用。
        geoRef.current.main = { w, h }
        // 同步记住主窗目标尺寸（含手动缩放），供展开还原，不读回 OS
        mainSizeRef.current = { w, h }
        patch.win_w = w
        patch.win_h = h
      } else {
        miniSizeRef.current = { w, h }
      }
    }
    // 关键：把新几何同步进内存与 React 状态。后续任何以 config 为底稿的整份保存
    // （例如折叠时的 saveConfig({...config, collapsed})）都以它为准；若不跟上，
    // 就会用启动时的旧 win_w/win_h 把刚拉好的尺寸覆盖回去（表现为"拉了主窗、
    // 折叠后退出，重启尺寸不是最后一次的尺寸"）。
    const nextCfg = { ...c, ...patch }
    configRef.current = nextCfg
    setConfig(nextCfg)
    saveConfig(nextCfg).catch(() => {})
  }

  // 常驻监听窗口尺寸/位置变化，按当前模式记窗口几何（折叠态与展开态都覆盖）
  useEffect(() => {
    let cancelled = false
    ;(async () => {
      try {
        const r = await win.onResized(async () => {
          if (suppressGeoRef.current) return
          // 同步最大化状态（系统快捷键、双击标题栏也会触发），保证图标与窗口一致
          const nowMax = await win.isMaximized().catch(() => false)
          setMaximized(nowMax)
          // 最大化后的尺寸是屏幕尺寸，不参与几何记录
          if (nowMax) return
          // 最小化同样会触发 onResized，此时 innerSize 是最小化后的尺寸（144x19）。
          // 必须在这里就挡掉：否则它会被当成"用户真实缩放"进入写盘流程。
          const nowMin = await win.isMinimized().catch(() => false)
          if (nowMin) return
          // 区分"我们自己的 set_size 落定"与"用户真实拖拽缩放"：
          // 以物理像素比较（set_size(PhysicalSize) 精确，读回值与目标一致），
          // 差 ≤2px 视为同一尺寸，忽略；明显偏离才视为真实缩放，写盘。
          // 与保存口径一致，也用内部尺寸比较
          const sz = await win.innerSize()
          const ow = sz.width as number
          const oh = sz.height as number
          const target = collapsedRef.current ? miniSizeRef.current : mainSizeRef.current
          if (target && Math.abs(ow - target.w) <= 2 && Math.abs(oh - target.h) <= 2) return
          scheduleGeoSave(false)
        })
        const m = await win.onMoved(() => scheduleGeoSave(true))
        if (!cancelled) {
          geometryUnlisten.current.r = r
          geometryUnlisten.current.m = m
        }
      } catch (e) {
        console.error(e)
      }
    })()
    return () => {
      cancelled = true
      geometryUnlisten.current.r?.()
      geometryUnlisten.current.m?.()
    }
  }, [])

  // 折叠为极简两行（输入 + 输出），或展开还原。折叠前记住几何，展开时还原。
  // 折叠时只放宽最小尺寸、不锁最大，允许自由缩放；拖动用原生 startDragging。
  const toggleCollapse = async (next: boolean) => {
    if (next === collapsed) return
    setCollapsed(next)
    // 立即同步，避免 setSize 触发的 onResized 在重渲染前用旧值把几何写错槽位（主/折叠尺寸互相喂大）
    collapsedRef.current = next
    // 折叠/展开期间屏蔽 onResized 自动存盘，改由下面显式 doGeoSave(forceSize) 用"目标值"存盘，
    // 彻底切断"OS 读回尺寸 → 存盘 → 再 setSize"的反馈放大回路
    suppressGeoRef.current = true
    try {
      if (next) {
        // 折叠为默认最小状态（350x150 逻辑）；会话内已拉伸过则沿用上次尺寸
        // （仅会话内记忆，不写盘：退出重启后首次折叠回到默认最小态）
        const m = miniSizeRef.current
        const sf = await win.scaleFactor()
        const tw = m?.w ?? Math.round(MINI_W * sf)
        const th = m?.h ?? Math.round(MINI_H * sf)
        await win.setMinSize(new LogicalSize(MINI_MIN_W, MINI_MIN_H))
        await win.setSize(new PhysicalSize(tw, th))
        // 用精确目标值更新会话内记忆，不读回 OS
        await doGeoSave(true, { w: tw, h: th })
      } else {
        // 折叠时下限被放宽到 350x150，展开要还原成"聊天区 450 + 常驻面板"
        // （不能写回固定的 360 —— 那会让常驻着的面板又把聊天区挤窄）
        await setWindowMinWidth(windowMinW).catch(() => {})
        // 展开还原主窗尺寸（物理像素；位置自折叠起保持不变，无需重设）
        const m = mainSizeRef.current
        if (m) {
          await win.setSize(new PhysicalSize(m.w, m.h))
          await doGeoSave(false, { w: m.w, h: m.h })
        } else {
          await doGeoSave(false)
        }
      }
    } catch (e) {
      console.error(e)
    } finally {
      // 稍延迟解屏蔽，确保本次 setSize 触发的 onResized 都已丢弃（不覆盖目标值）
      window.setTimeout(() => {
        suppressGeoRef.current = false
      }, 400)
    }
    // 用最新的 configRef（几何刚被 doGeoSave 同步过），不用渲染时捕获的旧 config，
    // 否则会把刚拉好的窗口尺寸覆盖回旧值
    const cur = configRef.current
    if (cur) {
      const updated = { ...cur, collapsed: next }
      configRef.current = updated
      setConfig(updated)
      await saveConfig(updated).catch((e) => console.error(e))
    }
  }

  // 悬浮侧边栏开关的吸附位置：拖动换边后写回配置（与 sidebar_w 同层记忆）
  const setFloat = (p: SidebarFloat) => {
    setFloatPos(p)
    const c = configRef.current
    if (c) {
      const updated = { ...c, sidebar_float: p }
      setConfig(updated)
      saveConfig(updated).catch((e) => console.error(e))
    }
  }

  // 面板宽度落盘：由外壳在**拖动结束时**回调（拖动过程中只改内存，避免每帧写盘）
  const commitWidth = (w: number) => {
    const c = configRef.current
    if (!c) return
    const updated = { ...c, sidebar_w: w }
    configRef.current = updated
    setConfig(updated)
    saveConfig(updated).catch((e) => console.error(e))
  }

  // 右侧面板宽度落盘（写 right_w，与左侧的 sidebar_w 分开记）
  const commitRightWidth = (w: number) => {
    const c = configRef.current
    if (!c) return
    const updated = { ...c, right_w: w }
    configRef.current = updated
    setConfig(updated)
    saveConfig(updated).catch((e) => console.error(e))
  }
  const toggleAlwaysOnTop = async () => {
    if (!config) return
    const next = !alwaysOnTop
    setAlwaysOnTopState(next)
    try {
      await saveConfig({ ...config, always_on_top: next })
      await setAlwaysOnTop(next)
    } catch (e) {
      console.error(e)
    }
  }

  // 常驻切换：扩/缩主窗口，并写盘。常驻态由悬浮钮右键「常驻显示 / 取消常驻」控制，
  // 侧边栏头原来的「常驻」按钮已移除（职责转移到悬浮钮）。
  const setPinnedState = (next: boolean) => {
    setPinned(next)
    // 窗口外扩由外壳自己通知后端（监听 docked 变化）
    // 进入常驻：关闭覆盖层（常驻态本身即始终可见）；退出常驻：回到覆盖层可见
    setSidebarOpen(!next)
    const c = configRef.current
    if (c) {
      // setConfig 同步 configRef：外扩窗口会触发 onResized→doGeoSave 整体回写，
      // 若 configRef 仍是旧值会把 pinned 冲回 false
      const updated = { ...c, pinned: next }
      configRef.current = updated
      setConfig(updated)
      saveConfig(updated).catch((e) => console.error(e))
    }
  }
  const onPin = () => setPinnedState(true)
  const onUnpin = () => setPinnedState(false)

  // 新建提示词：复用工厂函数，建完自动切到「提示词」分页并展开侧边栏。
  // 提示词库不在 config 里，所以基于 prompts 状态追加。
  const newPrompt = () => {
    const t = newPromptTemplate()
    savePrompts([...prompts, t])
    setSidebarTab('prompt')
    setSidebarOpen(true)
  }

  // 悬浮钮右键菜单的「新建」：先确保侧边栏展开并切到对应分页，再执行
  const menuNewConversation = () => {
    setSidebarTab('conv')
    setSidebarOpen(true)
    newConversation()
  }
  const menuNewPrompt = () => {
    setSidebarTab('prompt')
    setSidebarOpen(true)
    newPrompt()
  }
  const menuTab = (t: 'conv' | 'prompt' | 'skill' | 'ws') => {
    setSidebarTab(t)
    setSidebarOpen(true)
  }

  // 新建工作空间：弹文件夹选择器 → 默认名=文件夹名 → 生成条目入列并设为当前。
  // 写入走 saveConfig（落盘）+ setConfig（同步 App 状态），与整份配置保存同套路。
  const createWorkspace = async () => {
    if (!config) return
    try {
      const picked = await openFileDialog({ multiple: false, directory: true })
      const dir = Array.isArray(picked) ? picked[0] : picked
      if (!dir) return
      const name = dir.split(/[\\/]/).filter(Boolean).pop() ?? '工作空间'
      const id =
        (globalThis.crypto as Crypto | undefined)?.randomUUID?.() ??
        `ws-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 8)}`
      const next: AppConfig = {
        ...config,
        workspaces: [
          ...(config.workspaces ?? []),
          { id, name, path: dir, created_at: new Date().toISOString() },
        ],
        active_workspace: id,
      }
      // Tab 独占写入：只落 workspaces.json，不经设置保存那条整份覆盖的通道
      await saveWorkspaces(next.workspaces ?? [], next.active_workspace ?? null)
      setConfig(next)
    } catch (e) {
      notifyError(e, '创建工作空间失败')
    }
  }

  // 悬浮钮的点击语义（单击展开 / 收起、常驻时取消常驻、双击常驻）统一由外壳
  // FloatSidebarToggle 解释，这里只提供最原子的三件事：开/关、直接收起、常驻切换。

  // **窗口总宽下限** = 聊天区最小宽度 + 所有常驻面板的当前宽度。
  // 必须两侧相加：只算一侧时，另一侧常驻着的那块会被当成"可以挤掉"，聊天区就守不住 450。
  // 由 App 统一算（外壳只知道自己那一侧），并**主动告诉后端**——否则窗口自己的两条边
  // （OS 原生 resize）根本不会被夹住，聊天区会被缩到没法用。
  const windowMinW =
    MIN_CHAT_WIDTH + (pinned ? sidebarWidth : 0) + (rightPinned ? rightWidth : 0)
  useEffect(() => {
    setWindowMinWidth(windowMinW).catch(() => {})
  }, [windowMinW])

  // 常驻（并排）时让主窗口外扩 300px，侧边栏进入文档流后不挤占聊天窗口；
  // 取消常驻则缩回。跳过首次挂载，避免启动时误把窗口缩小 300。
  // 常驻（并排）时侧边栏始终可见；否则由悬浮钮临时弹出/收回
  const sidebarVisible = isPanelVisible(pinned, sidebarOpen)

  // 右侧面板（设置）的常驻切换：外扩同样由外壳通知后端，这里只管状态
  const setRightPinnedState = (next: boolean) => {
    setRightPinned(next)
    // 进入常驻：关闭覆盖层（常驻态本身即始终可见）；退出常驻：回到覆盖层可见
    setRightOpen(!next)
    const c = configRef.current
    if (c) {
      const updated = { ...c, right_pinned: next }
      configRef.current = updated
      setConfig(updated)
      saveConfig(updated).catch((e) => console.error(e))
    }
  }

  /**
   * 发送时若发现"这个模式对应的能力还没配 provider / 模型"，把右侧面板**以抽屉形式**
   * 弹出并停在「服务」分类 —— 中间的聊天区与输入框内容原样不动。
   *
   * 不常驻（不把窗口撑宽）：配完点遮罩或再点设置图标就收；要常驻由用户自己双击。
   */
  const openServiceSettings = () => {
    setRightTab('service')
    setRightOpen(true)
  }

  // 快速切换某个能力当前使用的模型
  const switchSlot = async (cap: CapKey, index: number) => {
    if (!config) return
    const target = config[cap]
    if (!target || index < 0 || index >= target.slots.length) return
    const next: AppConfig = { ...config, [cap]: { ...target, active: index } }
    try {
      await saveConfig(next)
      setConfig(next)
    } catch (e) {
      console.error(e)
    }
  }

  // 切换**某个模式**的公网图床；'' = 该模式不使用图床。
  // 图床现在是各模式各自持有的一份参数，改动只影响该模式并立即持久化（后端按生效模式读取）。
  const selectImageHost = async (mode: CmdMode, id: string) => {
    if (!config) return
    const key = paramsKeyForMode(mode)
    const next: AppConfig = {
      ...config,
      [key]: { ...(config[key] ?? { image_host: null }), image_host: id },
    }
    try {
      await saveConfig(next)
      setConfig(next)
    } catch (e) {
      console.error(e)
    }
  }

  // 保存系统提示词模板库：内容按条目存成独立文件，单独写，不再走 saveConfig。
  // 好处：改一个模板不会牵动整份 config.json 重写，也不必再同步 configRef 防覆盖。
  const savePrompts = async (next: PromptTemplate[]) => {
    setPrompts(next)
    try {
      await savePromptsCmd(next)
    } catch (e) {
      console.error(e)
    }
  }

  // 保存技能库：同提示词库，按条目存成独立文件（参考文件在同目录 refs/，不进 config.json）。
  const saveSkills = async (next: Skill[]) => {
    setSkills(next)
    try {
      await saveSkillsCmd(next)
    } catch (e) {
      console.error(e)
    }
  }

  // 侧边栏点击技能 → 把 `/trigger ` 交给 ChatView 的输入框。
  // seq 用时间戳，保证连续点同一个技能也能触发（值相同也要让 effect 再跑一次）。
  const [pendingSkill, setPendingSkill] = useState<{ trigger: string; seq: number } | null>(null)
  const triggerSkill = (s: Skill) => setPendingSkill({ trigger: s.trigger, seq: Date.now() })

  const newConversation = async () => {
    try {
      const c = await createConversation()
      await refresh()
      setCurrentId(c.id)
    } catch (e) {
      console.error(e)
    }
  }

  if (!config || !current) {
    return (
      <div className="app">
        <div className="empty">加载中…</div>
      </div>
    )
  }

  // 左侧面板按「对话 / 提示词 / 技能」三个分类渲染。
  // 与右侧同一套路：三个 tab **共用同一个 ConversationPanel 实例**（元素类型与位置不变，
  // 只是 tab 变），所以切 tab 不会丢"正在编辑的会话名 / 提示词 / 技能"。
  // 「＋」的行为由 ConversationPanel 注册进来（它要用到内部的行内编辑状态机），
  // App 只保管这个函数，外壳点「＋」时转调。
  const newFromPanel = () => leftNewRef.current?.()
  const renderLeft = (t: 'conv' | 'prompt' | 'skill') => (
    <ConversationPanel
      conversations={convs}
      currentId={current.id}
      open={sidebarVisible}
      tab={t}
      onRegisterNew={(fn) => {
        leftNewRef.current = fn
      }}
      onSelect={(id) => {
        setCurrentId(id)
      }}
      onChange={refresh}
      onNewConversation={newConversation}
      systemPrompts={prompts}
      onPromptChange={savePrompts}
      skills={skills}
      onSkillChange={saveSkills}
      onSkillTrigger={triggerSkill}
    />
  )
  const leftTabs: SidebarTab[] = [
    { id: 'conv', label: '对话', render: () => renderLeft('conv'), onNew: newFromPanel },
    { id: 'prompt', label: '提示词', render: () => renderLeft('prompt'), onNew: newFromPanel },
    { id: 'skill', label: '技能', render: () => renderLeft('skill'), onNew: newFromPanel },
    {
      id: 'ws',
      label: '工作空间',
      render: () => <WorkspacePanel config={config} onSaved={setConfig} onCreate={createWorkspace} />,
      onNew: createWorkspace,
    },
  ]

  // 右侧面板按「服务 / 工具 / 常规」三个分类渲染。
  // 三个 tab **共用同一个 SettingsView 实例**（元素类型与位置不变，只是 group 变），
  // 所以切 tab 不丢草稿、也不会重复触发"本次会话只扫一次插件"。
  const renderRight = (g: RightGroupId) => (
    <SettingsView
      group={g}
      config={config}
      pluginStatus={pluginStatus}
      onSaved={(c) => setConfig(c)}
      onOpenLog={(id) => {
        openLogWindow(id).catch((e) => notifyError(e, '打开日志窗口失败'))
      }}
    />
  )

  return (
    <div className={`app ${collapsed ? 'collapsed' : ''}`}>
      {/* 全局 toast（notify/notifyError 的唯一呈现点）：替代被 WebView 抑制的 alert() */}
      <ToastHost />
      {!collapsed && (
        <div className="titlebar">
        <div className="titlebar-left">
          <span
            className="conv-title"
            data-tauri-drag-region
            title={`当前模型：${currentSlot(config.chat)?.model ?? '未配置'}`}
          >
            {current.title}
          </span>
        </div>
        <div className="titlebar-right">
          {/* 面板入口统一交给吸附在窗口边缘的悬浮钮（左键 / 右键菜单），
              标题栏不再放"设置""面板"这类按钮 —— 减少常驻元素与遮挡 */}
          <button
            className={`win-btn ${alwaysOnTop ? 'active' : ''}`}
            title={alwaysOnTop ? '取消置顶' : '窗口置顶（固定显示，失焦也不隐藏）'}
            onClick={toggleAlwaysOnTop}
          >
            <IconPin />
          </button>
          <button
            className="win-btn"
            title="折叠为极简（仅输入 + 输出一行）"
            onClick={() => toggleCollapse(true)}
          >
            <IconCollapseUp />
          </button>
          <button className="win-btn" title="最小化" onClick={minimizeWin}>
            <IconMinimize />
          </button>
          <button
            className="win-btn"
            title={maximized ? '还原' : '最大化'}
            onClick={toggleMaxWin}
          >
            {maximized ? <IconRestore /> : <IconMaximize />}
          </button>
          <button
            className="win-btn close"
            title="关闭（隐藏到托盘）"
            onClick={closeWin}
          >
            <IconX />
          </button>
        </div>
      </div>
      )}

      <div className="body">
        {!collapsed && (
          <Sidebar
            side="left"
            open={sidebarOpen}
            docked={pinned}
            width={sidebarWidth}
            windowMinWidth={windowMinW}
            onWidthChange={setSidebarWidth}
            onWidthCommit={commitWidth}
            onBackdropClick={() => setSidebarOpen(false)}
            tabs={leftTabs}
            activeTab={sidebarTab}
            onTabChange={(id) => setSidebarTab(id as 'conv' | 'prompt' | 'skill' | 'ws')}
          />
        )}

        {/* 中间**永远**是聊天区：`view` 整屏切换已废，设置只在右侧面板里，
            不再把聊天区整块换掉（也不会出现"SettingsView 同时挂两处"）。 */}
        <div className="main">
          <ChatView
            key={current.id}
            config={config}
            conversation={current}
            collapsed={collapsed}
            onExitCollapse={() => toggleCollapse(false)}
            onConversationChange={refresh}
            onOpenSettingsPanel={openServiceSettings}
            skills={skills}
            pendingSkill={pendingSkill}
            onSwitchSlot={switchSlot}
            onSelectImageHost={selectImageHost}
          />
        </div>

        {/* 右侧面板（设置）。
            与左侧一致：**始终挂载**，靠 class 在 collapsed / 展开之间切换，
            这样 CSS transition 才有起始状态 —— 条件渲染会让它"直接蹦出来"。
            内容先整体沿用 `SettingsView`（等阶段 3 再拆成多个 tab）。 */}
        <Sidebar
          side="right"
          open={rightOpen}
          docked={rightPinned}
          width={rightWidth}
          windowMinWidth={windowMinW}
          minPanelWidth={RIGHT_MIN_W}
          maxPanelWidth={RIGHT_MAX_W}
          onWidthChange={setRightWidth}
          onWidthCommit={commitRightWidth}
          onBackdropClick={() => setRightOpen(false)}
          tabs={rightTabs(renderRight)}
          activeTab={rightTab}
          onTabChange={setRightTab}
        />
      </div>
      {!collapsed && (
        <FloatSidebarToggle
          open={sidebarOpen}
          pinned={pinned}
          tab={sidebarTab}
          sidebarWidth={sidebarWidth}
          onToggle={() => setSidebarOpen((v) => !v)}
          onHide={() => setSidebarOpen(false)}
          onPin={onPin}
          onUnpin={onUnpin}
          onTabChange={menuTab}
          onNewConversation={menuNewConversation}
          onNewPrompt={menuNewPrompt}
          rightOpen={rightOpen}
          rightPinned={rightPinned}
          rightWidth={rightWidth}
          onToggleRight={() => setRightOpen((v) => !v)}
          onHideRight={() => setRightOpen(false)}
          onPinRight={() => setRightPinnedState(true)}
          onUnpinRight={() => setRightPinnedState(false)}
          pos={floatPos}
          onPosChange={setFloat}
        />
      )}
    </div>
  )
}

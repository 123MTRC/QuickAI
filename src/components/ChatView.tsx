import { convertFileSrc } from '@tauri-apps/api/core'

import { getCurrentWindow } from '@tauri-apps/api/window'
import {
  Fragment,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type MouseEvent as ReactMouseEvent,
  type ReactNode,
} from 'react'
import { modelName } from '../utils'
import { notifyError } from '../lib/notify'
import {
  IconUndo,
  IconTool,
  IconChevronDown,
  IconChevronRight,
  IconArrowDown,
  IconTrash,
  IconFile,
} from './icons'
import {
  addOut,
  appendStep,
  createTurn,
  finalizeTurn,
  resetTurn,
  buildImageSize,
  buildVideoParams,
  calcSize,
  clearConversation,
  clearPlan,
  regenerateChat,
  generateImage,
  generateVideo,
  onChunk,
  onDone,
  onError,
  onStep,
  onMediaResult,
  onPlanUpdate,
  onThink,
  onRound,
  onToolArgs,
  speak,
  voiceAudio,
  sttTranscribe,
  onVideoProgress,
  onUsage,
  onToolApprove,
  approveTool,
  type ApproveRequest,
  type Plan,
  type Usage,
  CALC_MODES,
  IMAGE_MEGAPIXELS,
  VIDEO_RESOLUTIONS,
  RATIOS,
  ratioLabel,
  parseRatio,
  currentSlot,
  sendMessage,
  cancelTurn,
  resolveInteractive,
  saveWorkspaceAttachment,
  revokeToolGrants,
  listToolGrants,
  openPathExternal,
  capKeyForMode,
  paramsKeyForMode,
  type AppConfig,
  type CalcMode,
  type CapKey,
  type Capability,
  type CmdMode,
  type Conversation,
  type MediaResult,
  type Out,
  type Skill,
  type Step,
  type Turn,
  type TurnAttachment,
} from '../lib/api'
import {
  allCommands,
  parseInput,
  getSlashToken,
  getAtToken,
  type ChatCommand,
  type RefItem,
} from '../lib/commands'

import {
  composeSkillPrompt,
  getTokens,
  imgTag,
  isSkillLarge,
  prettyArgs,
  redactDataUrls,
  skillProgressivePrompt,
  toStep,
} from '../lib/anchor'
import {
  highlightTokens,
  hitTokenAt,
  rewriteRefTokens,
  MediaView,
  RefThumb,
  getCaretCoordinates,
} from './chat/pieces'

import type { Peek } from './chat/pieces'
import { formatWsSize } from './FileExplorer'
import { WsDialog } from './WsDialog'
import {
  ModeChatIcon,
  ModeImageIcon,
  ModeVideoIcon,
  SendIcon,
  StopIcon,
} from './chat/icons'

/** 模式类型以 api.ts 的 CmdMode 为唯一定义，这里只是别名 */
type Mode = CmdMode


export default function ChatView({
  config,
  conversation,
  onConversationChange,
  onOpenSettingsPanel,
  skills,
  pendingSkill,
  onSwitchSlot,
  collapsed,
  onExitCollapse,
  onSelectImageHost,
}: {
  config: AppConfig
  conversation: Conversation
  onConversationChange: () => void
  /**
   * 当前模式的能力没配 provider / 模型时的去处：**弹出右侧面板并切到「服务」分类**。
   * 不是整屏切换 —— 聊天区与输入框内容都还在。
   */
  onOpenSettingsPanel: () => void
  /** 技能库：存在 skills/ 下的独立文件，不在 config.json；用于 `/` 菜单 */
  skills: Skill[]
  /** 侧边栏点击技能 → 把 `/trigger ` 填进输入框；seq 变化即触发一次 */
  pendingSkill?: { trigger: string; seq: number } | null
  onSwitchSlot: (cap: CapKey, index: number) => void
  /** 切换**当前模式**的公网图床（对话输入框上传图片后出现），'' = 该模式不使用图床 */
  onSelectImageHost: (mode: Mode, id: string) => void
  /** 折叠为极简状态：只显示输入 + 输出各一行 */
  collapsed?: boolean
  /** 退出折叠（展开还原） */
  onExitCollapse?: () => void
}) {
  const [mode, setMode] = useState<Mode>('chat')
  // `/` 菜单的命令列表 = 内置命令 + 用户技能（内置排前）
  const commands = useMemo(() => allCommands(skills), [skills])
  // 一轮 = 一个体块（user → process → outs），顺序由结构保证，无需任何"归位"逻辑
  const [turns, setTurns] = useState<Turn[]>(() => conversation.turns ?? [])
  // 会话级执行计划（P1 计划工具组）：本组件按 conversation.id 重挂载，直接从 props 初始化；
  // 之后由 plan://update 事件驱动刷新（create_plan / update_todo 改动即推送）
  const [plan, setPlan] = useState<Plan | null>(conversation.plan ?? null)
  // 兜底同步：App 每轮结束会 refresh 出新的 conversation 快照（含 plan，来自数据库），
  // 这里跟着对齐一次 —— plan://update 事件万一丢失，最迟一轮结束卡片也会出现。
  // 两路数据同源（工具改动时先落库再发事件），不会互相打架。
  const [confirmAbandon, setConfirmAbandon] = useState(false)
  // 撤销会话放行的确认模态（window.confirm 被 WebView 抑制，走应用内模态）
  const [revokeDialog, setRevokeDialog] = useState(false)
  useEffect(() => {
    setPlan(conversation.plan ?? null)
    // 计划被放弃后把「确认放弃」态复位，下次重新走两击确认
    setConfirmAbandon(false)
  }, [conversation])
  // 计划的继续与放弃（§8.9）
  const planPending =
    plan?.todos.some((t) => t.status === 'pending' || t.status === 'in_progress') ?? false
  // 交互卡片（工具第二批 present_interactive）：最新一条未关闭的 present 步骤。
  // 工具串行执行，同时最多一张在等；done/error 出现即视为关闭。从尾往前扫，
  // 历史轮次里已答复的卡片自然跳过。
  const pendingPresent = (() => {
    for (let ti = turns.length - 1; ti >= 0; ti--) {
      const steps = turns[ti].process.steps
      for (let j = steps.length - 1; j >= 0; j--) {
        const s = steps[j]
        if (s.name !== 'present_interactive') continue
        return s.phase === 'start' ? s : null
      }
    }
    return null
  })()
  // 两击确认放弃：第一击变「确认放弃?」，3 秒不点自动恢复——
  // Tauri WebView 里 window.confirm 不可靠，不依赖原生弹窗
  const abandonPlan = () => {
    if (!confirmAbandon) {
      setConfirmAbandon(true)
      window.setTimeout(() => setConfirmAbandon(false), 3000)
      return
    }
    setConfirmAbandon(false)
    setPlan(null)
    clearPlan(conversation.id).catch((e) => console.error(e))
  }
  const [input, setInput] = useState('')
  const [busy, setBusy] = useState(false)
  // 正在生成的那一轮：所有事件回调都按它定点写入对应层
  const activeTurnIdRef = useRef<string | null>(null)
  // 后端回传的累计 token 用量（chat://usage），chat://done 时随正文写入第 3 层
  const usageRef = useRef<Usage | null>(null)
  // 流式中的正文（属于 activeTurnIdRef 那一轮），渲染在第 3 层末尾。
  // 用 ref 同步镜像，保证事件回调里读到的一定是最新累积值（不受渲染批次影响）。
  const [streamText, setStreamText] = useState('')
  const streamTextRef = useRef('')
  const appendStream = useCallback((text: string) => {
    const next = streamTextRef.current + text
    streamTextRef.current = next
    setStreamText(next)
  }, [])
  const setStream = useCallback((text: string) => {
    streamTextRef.current = text
    setStreamText(text)
  }, [])
  // 思考流（§13.3）：与正文分通道累积，封口时随该轮 Out 落库、默认折叠显示
  const [thinkText, setThinkText] = useState('')
  const thinkTextRef = useRef('')
  // 参数流式指示（§13.13）：模型正在生成工具调用参数（大写入的「无声期」），
  // 瞬态显示不落库；工具真正开跑（step start）/封口/收尾时清除
  const [argsStreaming, setArgsStreaming] = useState(false)
  // 语音朗读（§17 语音插件）：单例播放器，正在播放的条目 key
  const audioRef = useRef<HTMLAudioElement | null>(null)
  const [playingKey, setPlayingKey] = useState<string | null>(null)
  // STT 语音输入（语音插件设计 §八）：idle / rec（录音中）/ stt（转写中）
  const [recState, setRecState] = useState<'idle' | 'rec' | 'stt'>('idle')
  const mediaRef = useRef<MediaRecorder | null>(null)

  // Float32 → 16kHz mono WAV（whisper 友好格式，规避 webm 容器解码差异）
  const encodeWav = useCallback((samples: Float32Array, sampleRate: number) => {
    const buf = new ArrayBuffer(44 + samples.length * 2)
    const v = new DataView(buf)
    const ws = (o: number, str: string) => {
      for (let i = 0; i < str.length; i++) v.setUint8(o + i, str.charCodeAt(i))
    }
    ws(0, 'RIFF')
    v.setUint32(4, 36 + samples.length * 2, true)
    ws(8, 'WAVE')
    ws(12, 'fmt ')
    v.setUint32(16, 16, true)
    v.setUint16(20, 1, true)
    v.setUint16(22, 1, true)
    v.setUint32(24, sampleRate, true)
    v.setUint32(28, sampleRate * 2, true)
    v.setUint16(32, 2, true)
    v.setUint16(34, 16, true)
    ws(36, 'data')
    v.setUint32(40, samples.length * 2, true)
    let o = 44
    for (let i = 0; i < samples.length; i++, o += 2) {
      const x = Math.max(-1, Math.min(1, samples[i]))
      v.setInt16(o, x < 0 ? x * 0x8000 : x * 0x7fff, true)
    }
    return buf
  }, [])

  const b64Of = useCallback(async (buf: ArrayBuffer) => {
    const bytes = new Uint8Array(buf)
    let bin = ''
    const CH = 0x8000
    for (let i = 0; i < bytes.length; i += CH) {
      bin += String.fromCharCode(...bytes.subarray(i, i + CH))
    }
    return btoa(bin)
  }, [])

  const startRecording = useCallback(async () => {
    try {
      const stream = await navigator.mediaDevices.getUserMedia({ audio: true })
      const rec = new MediaRecorder(stream)
      const chunks: Blob[] = []
      rec.ondataavailable = (e) => {
        if (e.data.size) chunks.push(e.data)
      }
      rec.onstop = () => {
        stream.getTracks().forEach((t) => t.stop())
        setRecState('stt')
        ;(async () => {
          try {
            const blob = new Blob(chunks, { type: rec.mimeType })
            const ab = await blob.arrayBuffer()
            // 16kHz AudioContext 解码即完成重采样
            const ac = new AudioContext({ sampleRate: 16000 })
            const pcm = await ac.decodeAudioData(ab)
            void ac.close()
            const wav = encodeWav(pcm.getChannelData(0), 16000)
            const b64 = await b64Of(wav)
            const text = await sttTranscribe(b64)
            if (text.trim()) {
              setInput((prev) => (prev.trim() ? `${prev.trimEnd()} ${text.trim()}` : text.trim()))
            }
          } catch (e) {
            notifyError(String(e))
          } finally {
            setRecState('idle')
          }
        })().catch((e) => {
          notifyError(String(e))
          setRecState('idle')
        })
      }
      rec.start()
      mediaRef.current = rec
      setRecState('rec')
    } catch (e) {
      notifyError(`麦克风不可用：${e}`)
    }
  }, [encodeWav, b64Of])

  const toggleRecording = useCallback(() => {
    if (recState === 'rec') {
      mediaRef.current?.stop()
      mediaRef.current = null
    } else if (recState === 'idle') {
      void startRecording()
    }
  }, [recState, startRecording])
  // 语音朗读（§17）：stop 停当前，play 播 base64，speakText 合成+播放
  const stopAudio = useCallback(() => {
    audioRef.current?.pause()
    audioRef.current = null
    setPlayingKey(null)
  }, [])
  const playResult = useCallback((mime: string, b64: string, key: string) => {
    stopAudio()
    const el = new Audio(`data:${mime};base64,${b64}`)
    audioRef.current = el
    setPlayingKey(key)
    el.onended = () => setPlayingKey((k) => (k === key ? null : k))
    el.play().catch(() => setPlayingKey(null))
  }, [stopAudio])
  const speakText = useCallback(
    async (text: string, key: string) => {
      if (playingKey === key) {
        stopAudio()
        return
      }
      try {
        const r = await speak(text.slice(0, 2000))
        playResult(r.mime, r.audio_base64, key)
      } catch (e) {
        notifyError(String(e))
      }
    },
    [playingKey, playResult],
  )
  const resetStream = useCallback(() => {
    streamTextRef.current = ''
    setStreamText('')
    thinkTextRef.current = ''
    setThinkText('')
  }, [])
  // 本轮过程总耗时（各步骤 ms 之和），结束时写进 process.total_ms
  const procMsRef = useRef(0)
  // 本轮步骤的同步镜像：去重/折叠需要可靠读取「当前已有哪些步骤」，
  // 不能依赖 setTurns 更新函数里的副作用（React 可能延迟或重复调用）
  const activeStepsRef = useRef<Step[]>([])
  // 过程折叠块的展开状态（按 turnId）
  const [expanded, setExpanded] = useState<Record<string, boolean>>({})
  // 上下文切断后「历史轮次」是否展开。**默认折叠**：切换会话会重新挂载本组件，
  // 所以每次回到这条对话都是折叠的 —— 正是"清空后历史收起来"想要的效果。
  const [showHistory, setShowHistory] = useState(false)

  // 定点更新某一轮（按 id 改对应层，绝不按数组位置推算）
  const patchTurn = useCallback((id: string, fn: (t: Turn) => Turn) => {
    setTurns((prev) => prev.map((t) => (t.id === id ? fn(t) : t)))
  }, [])

  // 统一入口：写第 2 层步骤（本地展示 + 落库同一份数据）。
  // 两种模式共用同一套规则：每个阶段各占一行，不再按来源折叠。
  const pushStep = useCallback(
    (step: Step) => {
      const id = activeTurnIdRef.current
      if (!id) return
      // generate_* 的过程统一由内置链路的 gen://step（三阶段）呈现：
      // Agent 工具级的 start 不占位；done 若已有 gen 记录就跳过，避免同一件事重复两遍。
      // 若一个 gen 记录都没有（如缺 prompt 直接失败），则仍补一条，避免记录丢失。
      if (step.source === 'agent' && step.name.startsWith('generate_')) {
        if (step.phase === 'start') return
        const hasGen = activeStepsRef.current.some(
          (x) => x.source === 'manual' && x.name === step.name,
        )
        if (hasGen) return
      }
      // 耗时只在「真正记下来的步骤」上累加（被去重跳过的不能计入，否则重复计数）
      procMsRef.current += step.ms ?? 0
      const steps = [...activeStepsRef.current, step]
      activeStepsRef.current = steps
      patchTurn(id, (t) => ({ ...t, process: { ...t.process, steps } }))
      // 步骤后端直写（#4，§11.2）：agent 步骤由后端直接落库（run_conversation
      // 的 record_step 双写），前端只负责实时显示——不再回写（两端同步的链路
      // 断一条，round 丢失那类静默降级从根上消灭）。manual 链路（生图/生视频）
      // 的发射点不在 record_step 管辖内，仍走前端回写。
      if (step.source !== 'agent') {
        appendStep(conversation.id, id, step).catch((e) => console.error(e))
      }
    },
    [conversation.id, patchTurn],
  )

  // 统一入口：写第 3 层产出（本地展示 + 落库同一份数据）
  const pushOut = useCallback(
    (out: Out) => {
      const id = activeTurnIdRef.current
      if (!id) return
      patchTurn(id, (t) => ({ ...t, outs: [...t.outs, out] }))
      addOut(conversation.id, id, out).catch((e) => console.error(e))
    },
    [conversation.id, patchTurn],
  )

  const [files, setFiles] = useState<RefItem[]>([])
  // 最新 files 的引用，供回调里读取（删除/重写 @引用 时需要）
  const filesRef = useRef(files)
  filesRef.current = files
  // 上传文件的稳定自增 id（仅用于 key，引用仍按位置 @N）
  const fileSeq = useRef(0)
  const [showVideoOpts, setShowVideoOpts] = useState(false)
  // 视频生成模式：auto = 智能参考（无图→文生，有图→参考）；keyframe = 首尾帧
  const [vGenMode, setVGenMode] = useState<'auto' | 'keyframe'>('auto')
  // 首尾帧模式专用：两个独立槽位（各 0/1 张，至少一个非空）
  const [firstFrame, setFirstFrame] = useState<string | null>(null)
  const [lastFrame, setLastFrame] = useState<string | null>(null)
  // 同步 ref：粘贴时用于同步判断下一个空槽位（首帧优先）
  const firstFrameRef = useRef<string | null>(null)
  const lastFrameRef = useRef<string | null>(null)
  const setFirstFrameSlot = (v: string | null) => { firstFrameRef.current = v; setFirstFrame(v) }
  const setLastFrameSlot = (v: string | null) => { lastFrameRef.current = v; setLastFrame(v) }
  // 视频参数：分辨率(480/720/1080P) + 比例 + 时长
  const [vRes, setVRes] = useState(720)
  const [vRatio, setVRatio] = useState('16:9')
  const [vSeconds, setVSeconds] = useState(5)
  // 生图参数：分辨率(MP，最多 1MP) + 比例 + 计算方式
  const [showImageOpts, setShowImageOpts] = useState(false)
  const [iMp, setIMp] = useState(1)
  const [iRatio, setIRatio] = useState('1:1')
  const [iMode, setIMode] = useState<CalcMode>('edge')
  const [dragOver, setDragOver] = useState(false)
  // 文件管理器右键「插入输入框」：窗口事件解耦（WorkspacePanel 发、这里收）
  useEffect(() => {
    const onInsert = (e: Event) => {
      const text = (e as CustomEvent<string>).detail
      if (!text) return
      setInput((prev) => (prev ? `${prev} ${text}` : text))
    }
    window.addEventListener('quickai:insert-input', onInsert)
    return () => window.removeEventListener('quickai:insert-input', onInsert)
  }, [])
  // 会话级放行：挂载时拉取本会话树已放行的工具（后端按树根记存，含子会话审批的放行）
  useEffect(() => {
    let cancelled = false
    listToolGrants(conversation.id)
      .then((keys) => {
        if (!cancelled) setToolGrants(keys)
      })
      .catch(() => {})
    return () => {
      cancelled = true
    }
  }, [conversation.id])
  const revokeAllGrants = () => {
    revokeToolGrants(conversation.id).catch((e) => notifyError(e, '撤销放行失败'))
    setToolGrants([])
  }
  // 历史引用：以「轮」为单位（一轮含输入 + 过程 + 产出）
  const [refs, setRefs] = useState<Turn[]>([])
  // 危险工具审批：后端执行前发来的请求（每次一个，后端会等回话）
  const [approveReq, setApproveReq] = useState<ApproveRequest | null>(null)
  // 会话级工具放行（会话级工具放行设计）：本会话树已放行的工具键列表。
  // 后端按会话树根记存（子会话继承），前端随会话挂载——同生命周期。
  const [toolGrants, setToolGrants] = useState<string[]>([])
  const listRef = useRef<HTMLDivElement>(null)
  const dragCount = useRef(0)
  // 视频结果是异步事件，回调里要用最新的会话 id
  const convIdRef = useRef(conversation.id)
  convIdRef.current = conversation.id

  // 锚点指令：/ 命令菜单与 @ 引用菜单的状态
  const inputRef = useRef<HTMLTextAreaElement>(null)
  const backdropRef = useRef<HTMLDivElement>(null)
  const [caret, setCaret] = useState(0)
  const [slashSel, setSlashSel] = useState(0)
  const [atSel, setAtSel] = useState(0)
  const [menuDismiss, setMenuDismiss] = useState(false)

  // 侧边栏点击技能 → 把 `/trigger ` 填进输入框并聚焦。
  // 不直接发送：技能是"咒语"，后面通常还要跟内容（如 /翻译 后面接原文）。
  useEffect(() => {
    if (!pendingSkill) return
    setInput(`/${pendingSkill.trigger} `)
    setMenuDismiss(false)
    inputRef.current?.focus()
    // 依赖 seq：连续点同一个技能时值相同也要再触发一次
  }, [pendingSkill?.seq])

  // 引用条（批量管理）选中的文件序号，以及“替换为”面板的开关
  const [selRefs, setSelRefs] = useState<number[]>([])
  const [showReplace, setShowReplace] = useState(false)
  // 输入框包裹层（用于把 hover 预览卡定位在鼠标处）
  const wrapRef = useRef<HTMLDivElement>(null)
  // 输入框高度：可向上拖拽放大，记忆到 localStorage（默认 140）
  const [composerH, setComposerH] = useState<number>(() => {
    const saved = Number(localStorage.getItem('composer-height'))
    return saved >= 62 ? saved : 140
  })
  const composerHRef = useRef(composerH)
  composerHRef.current = composerH
  // 顶部拖拽条：按住向上拖增大输入框高度
  const startComposerResize = useCallback(
    (e: ReactMouseEvent) => {
      e.preventDefault()
      const startY = e.clientY
      const startH = composerH
      const onMove = (ev: MouseEvent) => {
        const next = Math.max(62, Math.min(startH + (startY - ev.clientY), window.innerHeight * 0.8))
        setComposerH(next)
      }
      const onUp = () => {
        document.removeEventListener('mousemove', onMove)
        document.removeEventListener('mouseup', onUp)
        document.body.style.userSelect = ''
        localStorage.setItem('composer-height', String(Math.round(composerHRef.current)))
      }
      document.body.style.userSelect = 'none'
      document.addEventListener('mousemove', onMove)
      document.addEventListener('mouseup', onUp)
    },
    [composerH],
  )
  // 鼠标悬浮在 @/命令 高亮上时的预览锚点（与光标预览共用渲染）
  const [hoverPeek, setHoverPeek] = useState<Peek | null>(null)
  // 点击输入框内 @N 高亮块 → 复用与打字 @ 相同的引用菜单做单条替换。
  // 记录被点那块的区间；acceptAt 选中后把该区间整块换成 @M（与引用条批量替换互补）。
  const [atReplaceRange, setAtReplaceRange] = useState<{
    start: number
    end: number
  } | null>(null)
  const syncCaret = () => {
    const ta = inputRef.current
    if (ta) setCaret(ta.selectionStart ?? 0)
  }

  // 输入行首的 /命令 时，实时把 mode 切到对应能力（模型下拉 / 参数面板随之更新）
  useEffect(() => {
    const m = input.match(/^\s*\/(\S+)/)
    if (m) {
      const found = commands.find((c) => c.name === m[1].toLowerCase())
      if (found) setMode(found.mode)
    }
  }, [input])

  // 图床是**各模式各自持有的一份参数**，不再按当前模式去拨一个全局开关
  // （旧实现会把用户的选择覆盖掉，且让 Agent 在对话模式下误判为"未启用"）。
  // 三态：null = 未设置走模式默认（对话/绘图=不使用，视频=使用首个可用图床）；
  //       '' = 用户显式设为不使用；'id' = 用户指定。
  const modeParamsKey = paramsKeyForMode(mode)
  const modeImageHost: string | null = config[modeParamsKey]?.image_host ?? null
  const effectiveImageHost =
    modeImageHost ??
    (mode === 'video' ? (config.image_hosts.find((h) => h.endpoint.trim())?.id ?? '') : '')

  // "原图比例"：读取第一张输入图的真实宽高比；没有图则回落到 1:1
  const resolveRatio = (ratio: string, imgs: string[]): Promise<string> =>
    ratio !== 'auto'
      ? Promise.resolve(ratio)
      : new Promise<string>((resolve) => {
          const src = imgs[0]
          if (!src) return resolve('1:1')
          const img = new Image()
          img.onload = () =>
            resolve(
              img.naturalWidth && img.naturalHeight
                ? `${img.naturalWidth}:${img.naturalHeight}`
                : '1:1',
            )
          img.onerror = () => resolve('1:1')
          img.src = src
        })

  // 参数区：图片按 MP（最多 1MP）；视频按垂直分辨率 480/720/1080P，无计算方式
  const renderMediaOpts = (
    kind: 'image' | 'video',
    mp: number,
    setMp: (v: number) => void,
    ratio: string,
    setRatio: (v: string) => void,
    mode?: CalcMode,
    setMode?: (v: CalcMode) => void,
    hasImage?: boolean,
  ) => (
    <div className="opt-body">
      <div className="slot-row">
        <label>分辨率</label>
        <select value={String(mp)} onChange={(e) => setMp(Number(e.target.value))}>
          {kind === 'video'
            ? VIDEO_RESOLUTIONS.map((r) => (
                <option key={r.id} value={r.height}>
                  {r.label}
                </option>
              ))
            : IMAGE_MEGAPIXELS.map((r) => (
                <option key={r.id} value={r.mp}>
                  {r.label}
                </option>
              ))}
        </select>
      </div>
      <div className="slot-row">
        <label>比例</label>
        <select value={ratio} onChange={(e) => setRatio(e.target.value)}>
          {RATIOS.map((r) => (
            // "原图比例"只有在带图时才可选
            <option key={r} value={r} disabled={r === 'auto' && !hasImage}>
              {ratioLabel(r)}
            </option>
          ))}
        </select>
      </div>
      {kind === 'image' && mode && setMode && (
        <div className="slot-row">
          <label>计算方式</label>
          <select value={mode} onChange={(e) => setMode(e.target.value as CalcMode)}>
            {CALC_MODES.map((m) => (
              <option key={m.id} value={m.id}>
                {m.label}
              </option>
            ))}
          </select>
        </div>
      )}
    </div>
  )

    // 参数区右侧的实时尺寸提示
  const sizeHint = (mp: number, ratio: string, mode: CalcMode, kind: 'image' | 'video' = 'image') => {
    if (ratio === 'auto') return '按原图比例'
    if (kind === 'video') {
      const [rw, rh] = parseRatio(ratio)
      return `${Math.round((mp * rw) / rh)} × ${mp}`
    }
    return calcSize(mp, ratio, mode).join(' × ')
  }

  // 把本轮「过程步骤」落库，使其像对话一样持久化（切换会话/关闭重开不丢）。
  useEffect(() => {
    const unsubs: Array<() => void> = []
    // 竞态保险：订阅是异步的（每个 .then 才拿到 unlisten 函数）。若清理函数先跑了，
    // 那些还没 resolve 的订阅就**永远不会被取消** —— 它们会继续往已卸载的会话里推。
    // 所以清理时置 cancelled，迟到的 unlisten 当场执行掉。
    let cancelled = false
    const track = (f: () => void) => {
      if (cancelled) f()
      else unsubs.push(f)
    }
    // 流式正文：属于 activeTurnIdRef 那一轮的第 3 层（渲染时追加在 outs 之后）
    onChunk((text) => {
      appendStream(text)
    }).then(track)
    // 思考增量（§13.3）：与正文分通道，分别累积互不污染
    onToolArgs(() => {
      setArgsStreaming(true)
    }).then(track)
    onThink((chunk) => {
      const next = thinkTextRef.current + chunk
      thinkTextRef.current = next
      setThinkText(next)
    }).then(track)
    // 轮次封口（§13.3）：本轮流式结束且模型要调工具——把累积的思考+正文封成
    // 一条本地 Out、双清两条流，下一轮从空白气泡开始。空叙述不留空气泡
    //（后端落库同样跳过）；封口数据本地就有，事件只是信号。
    onRound(({ round }) => {
      const id = activeTurnIdRef.current
      if (!id) return
      const text = streamTextRef.current.trim()
      const thinking = thinkTextRef.current.trim()
      if (text || thinking) {
        patchTurn(id, (t) => ({
          ...t,
          outs: [...t.outs, { kind: 'text', text, round, thinking: thinking || null }],
        }))
      }
      resetStream()
      setArgsStreaming(false)
    }).then(track)
    onError((text) => {
      // 错误也是第 3 层的一项产出
      pushOut({ kind: 'error', error: text })
      setBusy(false)
      resetStream()
      setArgsStreaming(false)
      activeTurnIdRef.current = null
      onConversationChange()
    }).then(track)
    onDone(() => {
      setBusy(false)
      const id = activeTurnIdRef.current
      const txt = streamTextRef.current.trim()
      const u = usageRef.current
      if (id) {
        // 收尾：正文进第 3 层（后端已写入同一份），过程总耗时进第 2 层
        if (txt.trim() || thinkTextRef.current.trim()) {
          patchTurn(id, (t) => ({
            ...t,
            outs: [
              ...t.outs,
              {
                kind: 'text',
                text: txt,
                // 最终轮的思考随最终产出一起落（§13.5）
                thinking: thinkTextRef.current || null,
                usage: u
                  ? {
                      elapsedMs: u.elapsed_ms,
                      promptTokens: u.prompt_tokens,
                      completionTokens: u.completion_tokens,
                      totalTokens: u.total_tokens,
                    }
                  : null,
              },
            ],
          }))
        }
        finalizeTurn(conversation.id, id, procMsRef.current).catch((e) => console.error(e))
        patchTurn(id, (t) => ({ ...t, process: { ...t.process, total_ms: procMsRef.current } }))
      }
      resetStream()
      setArgsStreaming(false)
      // 自动朗读（§17 语音插件，默认关）：开关在语音插件自己的配置里
      //（plugin_cfg["voice-tool"].config.auto_read，config_ui 声明式）
      const autoRead =
        config.plugin_cfg?.['voice-tool']?.config?.auto_read === 'true'
      if (autoRead && txt.trim() && txt.length <= 2000) {
        speak(txt)
          .then((r) => playResult(r.mime, r.audio_base64, `auto-${Date.now()}`))
          .catch((e) => console.error(e))
      }
      activeTurnIdRef.current = null
      onConversationChange()
    }).then(track)
    // 后端 run_conversation 结束时回传累计 token 用量
    onUsage((u) => {
      usageRef.current = u
    }).then(track)
    // 危险工具审批：后端在执行前等我们回话。弹窗由用户决定；
    // 组件卸载/超时都不会卡住后端（它有 120 秒兜底，按拒绝处理）。
    onToolApprove((req) => {
      setApproveReq(req)
    }).then(track)
    // 过程步骤已统一为一条 step://event（用 source 区分 agent / manual），不再订阅两个事件。
    // Agent 调 generate_* 时同样记录三阶段，由 pushStep 去掉重复的「工具级」条目。
    onStep((raw) => {
      // 工具真正开跑：参数组织阶段结束，交给「正在执行」指示
      if (raw.phase === 'start') setArgsStreaming(false)
      // 模型自主朗读（§17）：tts_speak 完成且结果是音频路径 → 取回播放
      if (raw.name === 'tts_speak' && raw.phase === 'done' && raw.result) {
        let p = raw.result.trim()
        try {
          const j = JSON.parse(raw.result)
          if (j && typeof j.path === 'string') p = j.path
        } catch {
          /* content 即纯路径 */
        }
        voiceAudio(p)
          .then((r) => playResult(r.mime, r.audio_base64, `tts-${Date.now()}`))
          .catch((e) => console.error(e))
      }
      pushStep(toStep(raw as unknown as Record<string, any>, raw.source === 'agent' ? 'agent' : 'manual'))
    }).then(track)
    // 计划卡（P1 计划工具组）：create_plan / update_todo 改动后实时刷新；
    // 带 conversation_id 校验，避免并开多窗时串台
    onPlanUpdate((e) => {
      if (e.conversation_id === conversation.id) setPlan(e.plan)
    }).then(track)
    // 媒体产出已统一为一条 media://result（用 media_type 区分图片 / 视频）
    onMediaResult((r) => {
      const media = { kind: r.kind, value: r.value }
      if (r.media_type === 'video') {
        // 视频产出进第 3 层（结构保证它一定排在过程之后、输入之后）
        pushOut({ kind: 'video', media })
        setBusy(false)
        const id = activeTurnIdRef.current
        if (id) {
          finalizeTurn(conversation.id, id, procMsRef.current).catch((e) => console.error(e))
          patchTurn(id, (t) => ({ ...t, process: { ...t.process, total_ms: procMsRef.current } }))
        }
        resetStream()
        activeTurnIdRef.current = null
        onConversationChange()
      } else {
        pushOut({ kind: 'image', media })
      }
    }).then(track)
    onVideoProgress((text) => {
      setStream(text)
    }).then(track)
    return () => {
      cancelled = true
      unsubs.forEach((f) => f())
    }
  }, [
    onConversationChange,
    pushStep,
    pushOut,
    patchTurn,
    conversation.id,
    appendStream,
    setStream,
    resetStream,
    speakText,
    playResult,
    config,
  ])

  // 滚动：仅在用户已停留在底部时才自动跟随，否则只显示一个「回到底部」箭头，
  // 避免新消息强行把视图拽到底部、导致看不清上方内容
  const [atBottom, setAtBottom] = useState(true)
  // 时间轴联动高亮：视口顶部所在的轮
  const [tlActive, setTlActive] = useState<string | null>(null)
  const tlRafRef = useRef(0)
  const onScroll = () => {
    const el = listRef.current
    if (!el) return
    setAtBottom(el.scrollHeight - el.scrollTop - el.clientHeight < 48)
    // 时间轴联动高亮（rAF 节流）：视口顶部所在的轮
    if (tlRafRef.current) cancelAnimationFrame(tlRafRef.current)
    tlRafRef.current = requestAnimationFrame(() => {
      const root = listRef.current
      if (!root) return
      const cTop = root.getBoundingClientRect().top
      let cur: string | null = null
      root.querySelectorAll<HTMLElement>('[data-turn-id]').forEach((n) => {
        if (n.getBoundingClientRect().top <= cTop + 90) {
          cur = n.getAttribute('data-turn-id') ?? cur
        }
      })
      setTlActive(cur)
    })
  }
  useEffect(() => {
    const el = listRef.current
    if (el && atBottom) el.scrollTop = el.scrollHeight
  }, [turns, streamText, atBottom])
  // 时间轴跳转：平滑滚到该轮开头 + 短暂 flash 高亮（借参考项目 msg-flash 模式）
  const jumpToTurn = (id: string) => {
    const el = listRef.current?.querySelector<HTMLElement>(`[data-turn-id="${id}"]`)
    if (!el) return
    el.scrollIntoView({ behavior: 'smooth', block: 'start' })
    el.classList.add('msg-flash')
    window.setTimeout(() => el.classList.remove('msg-flash'), 1200)
  }

  const scrollToBottom = () => {
    const el = listRef.current
    if (el) {
      el.scrollTop = el.scrollHeight
      setAtBottom(true)
    }
  }

  // 当前模式对应的能力；一个能力可配多个模型，slot 是当前生效的那个
  const capKey: CapKey = capKeyForMode(mode)
  const cap: Capability | undefined = config[capKey]
  const slot = currentSlot(cap)
  const ready = Boolean(slot?.provider_id && slot?.model)

  const provLabel = (id: string) => {
    const p = config.providers.find((x) => x.id === id)
    return p ? p.name || p.base_url : ''
  }

  // ---- 再次生成：用同一条请求重跑一次，替换掉上次的产出 ----
  // 只重置这一轮的第 2、3 层（第 1 层用户输入原样保留），不再做数组截断，
  // 因此不会出现产出漂到输入之前、或过程记录跨轮累积的情况。
  const regenerate = async () => {
    if (busy) return
    const last = turns[turns.length - 1]
    if (!last) return

    setBusy(true)
    usageRef.current = null
    procMsRef.current = 0
    activeStepsRef.current = []
    resetStream()
    activeTurnIdRef.current = last.id
    // 本地与后端同步清空这一轮的过程与产出
    patchTurn(last.id, (t) => ({ ...t, process: { steps: [], total_ms: 0 }, outs: [] }))
    await resetTurn(conversation.id, last.id).catch((e) => console.error(e))

    try {
      if (last.mode === 'chat') {
        // 后端会重置该轮并重新生成，chunk 事件自动填充流式正文
        await regenerateChat(conversation.id)
        return
      }

      // 绘画 / 视频：用这一轮的用户输入重跑
      const prompt = last.user.text.replace(/^\[(绘画|视频)\]\s*/, '')
      const imgs = last.user.images ?? []

      if (last.mode === 'image') {
        const size = buildImageSize({
          mp: iMp,
          ratio: await resolveRatio(iRatio, imgs),
          mode: iMode,
        })
        const res = await generateImage(prompt, size, imgs.length ? imgs : undefined)
        pushOut({ kind: 'image', media: res })
        setBusy(false)
        const id = activeTurnIdRef.current
        if (id) {
          finalizeTurn(conversation.id, id, procMsRef.current).catch((e) => console.error(e))
          patchTurn(id, (t) => ({ ...t, process: { ...t.process, total_ms: procMsRef.current } }))
        }
        activeTurnIdRef.current = null
        resetStream()
        onConversationChange()
      } else {
        // 重新生成时首尾帧直接用当前槽位状态（槽位在发送后仍保留），避免从消息里猜谁是首帧
        const isKF = vGenMode === 'keyframe'
        const kfFrames = [firstFrame, lastFrame].filter((x): x is string => Boolean(x))
        const params = buildVideoParams({
          resolutionP: vRes,
          ratio: await resolveRatio(vRatio, isKF ? kfFrames : imgs),
          seconds: vSeconds,
        })
        // 结果通过 video://result 事件回来（在 onVideoResult 里落第 3 层）
        await generateVideo(
          prompt,
          params || undefined,
          isKF ? undefined : imgs.length ? imgs : undefined,
          isKF ? (firstFrame ?? undefined) : undefined,
          isKF ? (lastFrame ?? undefined) : undefined,
        )
      }
    } catch (e) {
      pushOut({ kind: 'error', error: String(e) })
      setBusy(false)
      activeTurnIdRef.current = null
      resetStream()
    }
  }

  // ---- 引用 / 接力：手动把某一轮历史拿来做下一次生成的素材 ----
  const toggleRef = (t: Turn) => {
    setRefs((prev) => (prev.some((x) => x.id === t.id) ? prev.filter((x) => x.id !== t.id) : [...prev, t]))
  }

  // 引用项里能真正当作“输入图片”用的地址：优先用户输入里的附件，否则取该轮第一个媒体产出。
  // 上传附件（data URL）、生成的 b64 图、以及 http(s) 图片地址；本地视频文件不能给服务端用。
  const usableImage = (t: Turn): string | undefined => {
    const att = t.user.images?.[0]
    if (att) return att
    for (const o of t.outs) {
      const md = o.media
      if (!md) continue
      if (md.kind === 'b64') return `data:image/png;base64,${md.value}`
      if (md.kind === 'url') {
        const v = md.value
        if (!/^https?:\/\//i.test(v)) continue
        if (/\.(mp4|webm|mov|m4v)(\?|$)/i.test(v)) continue
        return v
      }
    }
    return undefined
  }

  // 引用项的缩略图（仅用于界面展示，本地文件走 asset 协议）
  const mediaThumb = (md?: MediaResult | null): string | undefined => {
    if (!md) return undefined
    if (md.kind === 'b64') return `data:image/png;base64,${md.value}`
    if (md.kind === 'url') {
      return /^https?:\/\//i.test(md.value) ? md.value : convertFileSrc(md.value)
    }
    return undefined
  }

  // 附件改为拖拽 / 粘贴，不再需要“+ 图片”按钮。
  // 通用：图片走 dataURL；文本读全文（≤256KB 截断）；其它按 file 处理（发送时落盘
  // 工作空间 files/，路径告知模型）。三种模式对图片的语义不变。
  // 文本白名单（输入框文件支持优化，D2）：MIME 常为空的拖拽文件靠扩展名兜底，
  // 代码/配置文件是高频需求——白名单外的东西不值得赌 MIME。
  const TEXT_EXTS = [
    'txt', 'md', 'markdown', 'json', 'csv', 'log', 'xml', 'yml', 'yaml', 'html', 'htm',
    'ts', 'tsx', 'js', 'jsx', 'mjs', 'cjs', 'py', 'rs', 'go', 'java', 'kt', 'c', 'h',
    'cpp', 'cc', 'hpp', 'cs', 'swift', 'rb', 'php', 'lua', 'sh', 'bash', 'zsh', 'bat',
    'ps1', 'sql', 'r', 'pl', 'dart', 'vue', 'svelte', 'toml', 'ini', 'cfg', 'conf',
    'env', 'gitignore', 'properties', 'gradle', 'cmake', 'dockerfile', 'makefile',
  ]
  const isTextFile = (name: string, mime: string) =>
    mime.startsWith('text/') || TEXT_EXTS.includes(name.split('.').pop()!.toLowerCase())
  // 视频识别：MIME 常为空的拖拽文件靠扩展名兜底（与文本白名单同思路）
  const isVideoFile = (name: string, mime: string) =>
    mime.startsWith('video/') || /\.(mp4|webm|mov|m4v|avi|mkv|flv|wmv)$/i.test(name)
  // 文本注入上限：与文件管理器 fs_read_workspace_file 同一阈值（D3），心智一致
  const TEXT_CAP = 256 * 1024

  const addFiles = (list: FileList | File[] | null | undefined) => {
    if (!list) return
    Array.from(list).forEach((f) => {
      const id = `f${++fileSeq.current}`
      if (f.type.startsWith('image/')) {
        const reader = new FileReader()
        reader.onload = () =>
          setFiles((prev) => [
            ...prev,
            { id, kind: 'image', name: f.name, preview: String(reader.result), data: String(reader.result), size: f.size },
          ])
        reader.readAsDataURL(f)
      } else if (isTextFile(f.name, f.type)) {
        // 按字节读 + 截断（256KB）：与后端文件管理器同语义；TextDecoder 宽容解码
        const reader = new FileReader()
        reader.onload = () => {
          const bytes = new Uint8Array(reader.result as ArrayBuffer)
          const truncated = bytes.byteLength > TEXT_CAP
          const capped = truncated ? bytes.subarray(0, TEXT_CAP) : bytes
          const text = new TextDecoder('utf-8', { fatal: false }).decode(capped)
          setFiles((prev) => [
            ...prev,
            { id, kind: 'text', name: f.name, preview: text.slice(0, 40), data: text, size: f.size, truncated },
          ])
        }
        reader.readAsArrayBuffer(f)
      } else {
        // file 类不再静默丢弃：带 blob，发送时落盘工作空间 files/ 并把路径告知模型
        setFiles((prev) => [...prev, { id, kind: 'file', name: f.name, preview: '', size: f.size, blob: f }])
        // 视频文件：抽帧出缩略图，chip 像图片一样预览（真机反馈）；解码失败保持文件图标
        if (isVideoFile(f.name, f.type)) {
          videoThumb(f).then((thumb) => {
            if (thumb)
              setFiles((prev) => prev.map((x) => (x.id === id ? { ...x, videoThumb: thumb } : x)))
          })
        }
      }
    })
  }

  // 视频附件抽帧（Explorer 式预览）：blob URL 载入 video → seek 到约 1/10 时长
  // （避开全黑首帧）→ canvas 截帧转 JPEG dataURL。编解码失败/超时回落 null。
  const videoThumb = (file: File): Promise<string | null> =>
    new Promise((resolve) => {
      const url = URL.createObjectURL(file)
      const v = document.createElement('video')
      v.muted = true
      v.preload = 'metadata'
      let settled = false
      const done = (r: string | null) => {
        if (settled) return
        settled = true
        URL.revokeObjectURL(url)
        resolve(r)
      }
      const timer = window.setTimeout(() => done(null), 8000)
      v.onerror = () => {
        window.clearTimeout(timer)
        done(null)
      }
      v.onloadeddata = () => {
        const d = Number.isFinite(v.duration) && v.duration > 0 ? v.duration : 1
        v.currentTime = Math.min(1, d * 0.1)
      }
      v.onseeked = () => {
        window.clearTimeout(timer)
        try {
          const canvas = document.createElement('canvas')
          const scale = Math.min(1, 96 / Math.max(1, v.videoWidth))
          canvas.width = Math.max(1, Math.round((v.videoWidth || 96) * scale))
          canvas.height = Math.max(1, Math.round((v.videoHeight || 96) * scale))
          canvas.getContext('2d')?.drawImage(v, 0, 0, canvas.width, canvas.height)
          done(canvas.toDataURL('image/jpeg', 0.8))
        } catch {
          done(null)
        }
      }
      v.src = url
    })

  // ---- 文件管理器右键「插入输入框」（文件）→ @ 引用附件 ----
  // 读盘走资产协议 fetch → File → 与拖拽同一套分类建 chip；savedPath 标记
  // 来源已是工作空间，发送时不再重复落盘；最后插入 @N（N=新 chip 的 1-based 下标）。
  const ATTACH_IMAGE_EXTS = ['png', 'jpg', 'jpeg', 'gif', 'webp', 'bmp', 'ico', 'svg']
  const filesLenRef = useRef(0)
  useEffect(() => {
    filesLenRef.current = files.length
  }, [files])
  useEffect(() => {
    const onAttach = async (e: Event) => {
      const d = (e as CustomEvent<{ rel: string; name: string; abs: string }>).detail
      if (!d?.abs) return
      try {
        const res = await fetch(convertFileSrc(d.abs))
        if (!res.ok) throw new Error(`读取文件失败（HTTP ${res.status}）`)
        const blob = await res.blob()
        const id = `f${++fileSeq.current}`
        const ext = d.name.split('.').pop()?.toLowerCase() ?? ''
        const file = new File([blob], d.name)
        if (ATTACH_IMAGE_EXTS.includes(ext)) {
          const data = await fileToDataUrl(file)
          setFiles((prev) => [
            ...prev,
            { id, kind: 'image', name: d.name, preview: data, data, size: blob.size },
          ])
        } else if (isTextFile(d.name, blob.type)) {
          const bytes = new Uint8Array(await blob.arrayBuffer())
          const truncated = bytes.byteLength > TEXT_CAP
          const text = new TextDecoder('utf-8', { fatal: false }).decode(
            truncated ? bytes.subarray(0, TEXT_CAP) : bytes,
          )
          setFiles((prev) => [
            ...prev,
            { id, kind: 'text', name: d.name, preview: text.slice(0, 40), data: text, size: blob.size, truncated },
          ])
        } else {
          setFiles((prev) => [
            ...prev,
            {
              id,
              kind: 'file',
              name: d.name,
              preview: '',
              size: blob.size,
              blob: file,
              savedPath: { abs: d.abs, rel: d.rel },
            },
          ])
          if (isVideoFile(d.name, blob.type)) {
            videoThumb(file).then((thumb) => {
              if (thumb)
                setFiles((prev) => prev.map((x) => (x.id === id ? { ...x, videoThumb: thumb } : x)))
            })
          }
        }
        const idx = filesLenRef.current
        setInput((prev) => (prev ? `${prev} @${idx + 1} ` : `@${idx + 1} `))
      } catch (err) {
        notifyError(err, '添加附件失败')
      }
    }
    window.addEventListener('quickai:attach-from-workspace', onAttach)
    return () => window.removeEventListener('quickai:attach-from-workspace', onAttach)
    // 依赖 [] 一次挂载：isTextFile/TEXT_CAP/videoThumb/fileToDataUrl 都是纯函数，
    // files 最新长度走 filesLenRef
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  // 图片文件读成 data URL（首尾帧槽位 / 参考图 / 粘贴共用）
  const fileToDataUrl = (file: File): Promise<string> =>
    new Promise((resolve, reject) => {
      const reader = new FileReader()
      reader.onload = () => resolve(String(reader.result))
      reader.onerror = () => reject(reader.error)
      reader.readAsDataURL(file)
    })

  const onPaste = (e: React.ClipboardEvent<HTMLTextAreaElement>) => {
    const items = e.clipboardData?.items
    if (!items) return
    const imgs: File[] = []
    Array.from(items).forEach((it) => {
      if (it.type.startsWith('image/')) {
        const f = it.getAsFile()
        if (f) imgs.push(f)
      }
    })
    if (imgs.length === 0) return
    e.preventDefault()
    // 首尾帧模式：粘贴优先填入槽位（首帧优先，其次尾帧，都满则替换首帧）
    if (mode === 'video' && vGenMode === 'keyframe') {
      imgs.forEach((f) => {
        fileToDataUrl(f).then((url) => {
          if (!firstFrameRef.current) setFirstFrameSlot(url)
          else if (!lastFrameRef.current) setLastFrameSlot(url)
          else setFirstFrameSlot(url)
        })
      })
      return
    }
    addFiles(imgs)
  }

  // 首尾帧槽位用的隐藏文件选择框
  const firstFrameInputRef = useRef<HTMLInputElement>(null)
  const lastFrameInputRef = useRef<HTMLInputElement>(null)
  // 选中的图片读成 data URL 塞进对应槽位
  const readImageFile = (file: File, set: (v: string | null) => void) => {
    fileToDataUrl(file).then(set)
  }

  // 删除某个上传项：同时把输入里的 @N 引用修正（该序号删除、之后的序号前移），
  // 避免删除中间项后 @引用 指向错误文件。
  const removeUploaded = (index: number) => {
    setFiles((prev) => prev.filter((_, k) => k !== index))
    setInput((prev) =>
      rewriteRefTokens(prev, filesRef.current, (idx) =>
        idx === index ? null : idx > index ? idx - 1 : idx,
      ),
    )
  }

  // 在光标处插入 “@N ”
  const insertRef = (fileIndex: number) => {
    const ta = inputRef.current
    const pos = ta ? ta.selectionStart ?? input.length : input.length
    const token = `@${fileIndex + 1} `
    const next = input.slice(0, pos) + token + input.slice(pos)
    setInput(next)
    setMenuDismiss(false)
    requestAnimationFrame(() => {
      const p = pos + token.length
      ta?.focus()
      ta?.setSelectionRange(p, p)
      setCaret(p)
    })
  }

  // 清空消息＝**切断上下文**：后端记下切点 `context_cleared_at`，早于它的轮次不再发给模型。
  //
  // 前端**不删 turns**（旧实现是过滤本地数组，切一次会话重新挂载就全回来了 —— 那个 bug
  // 的根因）。历史轮次折叠在消息区顶部，可展开查看、可导出；当前对话照常继续。
  const clearChat = async () => {
    if (
      !window.confirm(
        '把当前显示的对话折叠为历史（不再发给模型）？记录仍保留，可随时展开查看和导出。',
      )
    )
      return
    try {
      await clearConversation(conversation.id)
      onConversationChange()
    } catch (e) {
      notifyError(e, '清空对话失败')
    }
  }

  // 请求停止本轮生成：只是给后端置一个标志，真正的中断发生在流式读取 / agent 轮次 /
  // 工具调用的间隙。已生成的内容照常收尾落库，随后仍会收到 done（busy 由 onDone 解除）。
  const stopTurn = () => {
    cancelTurn().catch((e) => notifyError(e, '停止生成失败'))
  }

  const send = async (overrideText?: string) => {
    // overrideText：程序化发送（如计划卡「继续」按钮）直接给定全文，绕开 setState 竞态。
    // 锚点解析：剥离 /命令，提取 @N 引用，得到目标模式与纯描述。
    // 模式优先级：显式写了 /命令 时以其为准（命令自动切换，等同点击）；
    // 否则沿用当前 mode（由顶部对话/绘图/视频按钮设定），按钮与命令效果一致且持续保持。
    const parsed = parseInput(overrideText ?? input, skills)
    const targetMode: Mode = parsed.command ? parsed.mode : mode
    const text = parsed.text
    // 命中用户技能时，把技能正文（含参考文件）拼在用户输入前面一起发给模型。
    // 这里要区分两件事：
    //   发送：技能内容 + 用户输入 → 合成一条 user 消息（技能是"咒语"，不是 system 人设）；
    //   记录：仍存 `/trigger …` 原文，技能内容**不进消息记录**，只记一条过程步骤。
    const skill = parsed.command ? skills.find((s) => s.trigger === parsed.command) : undefined
    // P3 渐进式披露（§9.3）：大技能不把正文拼进消息，改发「先 read_skill 读全文」指令，
    // token 成本与技能体积解耦。两个不走的情形：agent 总开关关着（没有 read_skill 可调，
    // 指令是死路）；小技能（省不出一次工具往返，全量注入更可靠）。
    const progressive = Boolean(skill && isSkillLarge(skill) && config.agent?.enabled !== false)
    const textForModel = skill
      ? progressive
        ? skillProgressivePrompt(skill, text)
        : [composeSkillPrompt(skill), text].filter(Boolean).join('\n\n')
      : text

    // @ 引用：有引用则只发被引用的项；无引用则发全部上传项（保持旧行为）
    const refItems = parsed.refIndices.length
      ? parsed.refIndices.map((i) => files[i]).filter((x): x is RefItem => Boolean(x))
      : files
    // 按类型拆分：图片→传给模型；文本→注入提示词（与其它引用文字合并）
    const atts = refItems.filter((r) => r.kind === 'image' && r.data).map((r) => r.data as string)
    const atTexts = refItems.filter((r) => r.kind === 'text' && r.data).map((r) => r.data as string)
    // 历史消息“引用/接力”提供的素材：文字 + 可用图片（与 @ 叠加）
    const refText = [...refs.map((t) => t.user.text).filter(Boolean), ...atTexts]
      .join('\n')
      .trim()
    const refImg = refs.map(usableImage).find((x): x is string => Boolean(x))
    const sendImages = refImg ? [refImg, ...atts] : atts
    // 首尾帧模式：两个槽位独立，且与参考图互斥（混传会被服务端拒绝）
    const isKeyframe = targetMode === 'video' && vGenMode === 'keyframe'
    const frames = isKeyframe
      ? [firstFrame, lastFrame].filter((x): x is string => Boolean(x))
      : []
    // 存进用户消息的图片：首尾帧模式下就是那两个槽位（便于回看与重新生成）
    const msgImages = isKeyframe ? frames : sendImages

    const hasFileRefs = refItems.some((r) => r.kind === 'file' && r.blob)
    if ((!text && !refText && msgImages.length === 0 && !hasFileRefs) || busy) return

    // 按解析出的模式重新校验对应能力是否就绪，避免沿用旧 mode 的就绪判断
    const capKey2: CapKey = capKeyForMode(targetMode)
    const slot2 = currentSlot(config[capKey2])
    if (!slot2?.provider_id || !slot2?.model) {
      onOpenSettingsPanel()
      return
    }

    setMode(targetMode)
    setInput('')
    setRefs([])
    setBusy(true)
    setFiles([])
    usageRef.current = null
    procMsRef.current = 0
    activeStepsRef.current = []
    resetStream()

    const label = targetMode === 'image' ? '绘画' : '视频'
    // file 类附件：发送时落盘工作空间 files/，路径告知模型（输入框文件支持优化，D1）。
    // 单个失败跳过并提示，不阻断整条消息；此前这类附件发送时被静默丢弃。
    // 来源已是工作空间的附件（右键插入）带 savedPath——不再重复落盘，直接引用。
    const savedPaths = new Map<string, { abs: string; rel: string | null }>()
    const savedLines: string[] = []
    for (const r of refItems) {
      if (r.kind !== 'file') continue
      if (r.savedPath) {
        savedPaths.set(r.id, { abs: r.savedPath.abs, rel: r.savedPath.rel })
        const loc = r.savedPath.rel ?? r.savedPath.abs
        const mb = ((r.size ?? 0) / 1024 / 1024).toFixed(1)
        savedLines.push(
          `（附件在工作空间内：${loc}，共 ${mb} MB。可用 read_file 读取或 run_command 处理。）`,
        )
        continue
      }
      if (!r.blob) continue
      try {
        const b64 = await b64Of(await r.blob.arrayBuffer())
        const saved = await saveWorkspaceAttachment(r.blob.name, b64)
        savedPaths.set(r.id, { abs: saved.abs_path, rel: saved.rel_path })
        const loc = saved.rel_path ?? saved.abs_path
        const mb = (r.blob.size / 1024 / 1024).toFixed(1)
        savedLines.push(
          `（附件已保存：${loc}，共 ${mb} MB。二进制文件你读不了内容，可用 run_command 等系统方式处理；文本类可用 read_file 读取。）`,
        )
      } catch (e) {
        notifyError(e, `附件 ${r.name} 保存失败，已跳过`)
      }
    }
    const refTextFinal = [refText, ...savedLines].filter(Boolean).join('\n')
    // 非图片附件元信息随轮次落库（对话流里显示用；内容不存——已注入提示词或已落盘）
    const storedAtts: TurnAttachment[] = refItems
      .filter((r) => r.kind !== 'image')
      .map((r) => ({
        kind: r.kind as 'text' | 'file',
        name: r.name,
        size: r.size,
        path: savedPaths.get(r.id)?.abs ?? null,
        path_rel: savedPaths.get(r.id)?.rel ?? null,
        thumb: r.videoThumb ?? null,
        truncated: r.truncated ?? false,
      }))
    // 绘画/视频没有历史上下文，引用项的文字拼接进提示词（引用在前，当前指令在后）
    const prompt = [refTextFinal, textForModel].filter(Boolean).join('\n')
    // chat 模式实际发给模型的文本（技能展开 + 引用/附件路径注入后）。
    // 随轮次存 sent_text——「重新生成」重放必须用它，记录里的原文只是给用户看的。
    const chatText = [refTextFinal, textForModel].filter(Boolean).join('\n\n')

    // 第 1 步（所有模式统一）：开一轮 → 写第 1 层用户输入，拿到 turnId。
    // 后续所有写入都按它定点定位，顺序由结构保证。
    // 记录里保留 `/trigger`：一眼能看出这次用了哪个技能
    const userText =
      targetMode === 'chat'
        ? skill
          ? `/${skill.trigger} ${text}`.trim()
          : text
        : `[${label}] ${prompt}`
    const turnId = await createTurn(
      conversation.id,
      targetMode,
      userText,
      msgImages.length ? msgImages : undefined,
      undefined,
      storedAtts.length ? storedAtts : undefined,
      targetMode === 'chat' ? chatText : undefined,
    ).catch((e) => {
      console.error(e)
      return null
    })
    if (!turnId) {
      setBusy(false)
      return
    }
    activeTurnIdRef.current = turnId

    // 技能应用记一条过程步骤：写清"用了哪个技能、带了哪些参考文件"（具体过程）。
    // 技能正文本身不进消息记录——否则几十 KB 会把对话存档撑爆。
    if (skill) {
      const refPaths = skill.refs?.map((r) => r.path) ?? []
      pushStep({
        id: `skill-${Date.now()}`,
        name: `skill:${skill.trigger}`,
        source: 'manual',
        phase: 'done',
        ms: 0,
        args: { trigger: skill.trigger, name: skill.name, refs: refPaths },
        result: refPaths.length
          ? `应用技能「${skill.name}」，附 ${refPaths.length} 个参考文件：${refPaths.join('、')}`
          : `应用技能「${skill.name}」`,
      })
    }

    setTurns((prev) => [
      ...prev,
      {
        id: turnId,
        created_at: Date.now(),
        mode: targetMode,
        user: {
          text: userText,
          images: msgImages.length ? msgImages : null,
          mode: targetMode,
          params: null,
          attachments: storedAtts.length ? storedAtts : null,
        },
        process: { steps: [], total_ms: 0 },
        outs: [],
      },
    ])

    if (targetMode === 'chat') {
      try {
        // 发给模型的是注入技能后的文本（chatText，上方已算好并随轮次存
        // sent_text 供「重新生成」重放）；记录里那条仍是 `/trigger …` 原文。
        await sendMessage(
          conversation.id,
          turnId,
          chatText,
          sendImages.length ? sendImages : undefined,
        )
      } catch (e) {
        pushOut({ kind: 'error', error: String(e) })
        setBusy(false)
        activeTurnIdRef.current = null
      }
      return
    }

    if (targetMode === 'image') {
      try {
        const size = buildImageSize({
          mp: iMp,
          ratio: await resolveRatio(iRatio, sendImages),
          mode: iMode,
        })
        const res = await generateImage(prompt, size, sendImages.length ? sendImages : undefined)
        // 产出进第 3 层（结构保证它排在过程之后）
        pushOut({ kind: 'image', media: res })
        setBusy(false)
        finalizeTurn(conversation.id, turnId, procMsRef.current).catch((e) => console.error(e))
        patchTurn(turnId, (t) => ({ ...t, process: { ...t.process, total_ms: procMsRef.current } }))
        activeTurnIdRef.current = null
        resetStream()
        onConversationChange()
      } catch (e) {
        pushOut({ kind: 'error', error: String(e) })
        setBusy(false)
        activeTurnIdRef.current = null
      }
      return
    }

    // 视频：命令只负责提交，结果通过 video://result 事件回来（在 onVideoResult 里落第 3 层）
    if (isKeyframe && frames.length === 0) {
      pushOut({ kind: 'error', error: '首尾帧模式需要至少选择一张「首帧」或「尾帧」图片' })
      setBusy(false)
      activeTurnIdRef.current = null
      return
    }
    try {
      const ratioSource = isKeyframe ? frames : sendImages
      const params = buildVideoParams({
        resolutionP: vRes,
        ratio: await resolveRatio(vRatio, ratioSource),
        seconds: vSeconds,
      })
      await generateVideo(
        prompt,
        params || undefined,
        isKeyframe ? undefined : sendImages.length ? sendImages : undefined,
        isKeyframe ? (firstFrame ?? undefined) : undefined,
        isKeyframe ? (lastFrame ?? undefined) : undefined,
      )
    } catch (e) {
      pushOut({ kind: 'error', error: String(e) })
      setBusy(false)
      activeTurnIdRef.current = null
    }
  }

  // 最后一轮（只有它带“再次生成”按钮）
  const lastTurn = turns[turns.length - 1]

  const toggleExpanded = (id: string) =>
    setExpanded((prev) => ({ ...prev, [id]: !prev[id] }))

  // ---- 第 2 层：过程步骤明细 ----
  // 两种模式共用同一套渲染：只按 phase 渲染，缺失的字段自动跳过。
  // 触发来源（Agent 自主调用 / 手动生成）不靠样式区分，改由标题栏的标记显示。
  const renderStep = (s: Step, j: number) => {
    const a = (s.args ?? {}) as Record<string, any>
    // 交互卡片（工具第二批）：入参是完整卡片正文，塞在提示行里又长又乱。
    // 过程明细只留一行状态；正文经 pendingPresent 的常驻卡片（输入框上方）展示。
    if (s.name === 'present_interactive' && s.phase === 'start') {
      return (
        <div className="conv-process-step" key={`${s.name}-${j}`}>
          <span className="tool-step-name">{'present_interactive · 交互卡片'}</span>
          <span className="hint"> · 等待用户回答（卡片在输入框上方）</span>
        </div>
      )
    }
    const isVideo = s.name === 'generate_video'
    // 上传图床工具：它是一次**真实的工具调用**，"过程里有没有这一步"就是"有没有用图床"的答案
    const isUpload = s.name === 'upload_image'
    // 视频模式标签：优先用后端算好的 mode；缺省时按字段推断，保证始终带「文生/参考生/首尾帧」
    const vMode = isVideo
      ? (a.mode as string ||
        ((a.first_frame || a.last_frame)
          ? '首尾帧'
          : a.images && (a.images as any[]).length
            ? '参考生'
            : '文生'))
      : ''
    // 入参：优先结构化字段（生图/生视频链路），否则退回原始 arguments（其它工具）
    // 视频走同构但视频化的字段（分辨率/时长/模式），与生图只在内容上区分，标题仍是工具原名
    const structArgs = isUpload
      ? [
          a.host ? `图床: ${a.host}` : '',
          a.images && (a.images as any[]).length
            ? `待上传(${(a.images as any[]).length}): ${(a.images as any[]).map(imgTag).join('、') || '无'}`
            : '',
        ].filter(Boolean)
      : isVideo
        ? [
            a.prompt ? `prompt: ${a.prompt}` : '',
            a.images && (a.images as any[]).length
              ? `参考图(${(a.images as any[]).length}): ${(a.images as any[]).map(imgTag).join('、') || '无'}`
              : '',
            a.first_frame ? `首帧: ${imgTag(a.first_frame)}` : '',
            a.last_frame ? `尾帧: ${imgTag(a.last_frame)}` : '',
            a.size ? `分辨率 ${a.size}` : '分辨率 默认',
            a.seconds ? `时长 ${a.seconds}s` : '时长 默认',
            `【${vMode}】`,
          ].filter(Boolean)
        : [
          a.prompt ? `prompt: ${a.prompt}` : '',
          a.size ? `size: ${a.size}` : '',
          a.params ? `params: ${a.params}` : '',
          a.images ? `参考图(${(a.images as any[]).length}): ${(a.images as any[]).map(imgTag).join('、') || '无'}` : '',
          a.first_frame ? `首帧: ${imgTag(a.first_frame)}` : '',
          a.last_frame ? `尾帧: ${imgTag(a.last_frame)}` : '',
        ].filter(Boolean)
    const argText = structArgs.length
      ? structArgs.join(' · ')
      : a.arguments
        ? redactDataUrls(String(a.arguments))
        : '无'
    return (
      <div className="conv-process-step" key={`${s.name}-${j}`}>
        {s.phase === 'start' && (
          <>
            <span className="tool-step-name">{`${s.name} · start入参`}</span>
            <span className="hint">{` ${argText}`}</span>
          </>
        )}
        {s.phase === 'done' && (
          <>
            <span className="tool-step-name">{`${s.name} · done完成`}</span>
            <span className="hint">
              {` · ${s.ms ?? 0}ms · ${s.result ?? ''}${
                isUpload && a.urls && (a.urls as any[]).length
                  ? ` · ${(a.urls as any[]).map(imgTag).join('、')}`
                  : ''
              }`}
            </span>
          </>
        )}
        {s.phase === 'error' && (
          <>
            <span className="tool-step-name">{`${s.name} · error失败`}</span>
            <span className="hint">{` · ${s.error ?? ''}`}</span>
          </>
        )}
      </div>
    )
  }

  // ---- 第 3 层：一项产出（文本 / 图片 / 视频 / 错误）----
  const renderOut = (t: Turn, o: Out, j: number) => (
    <div className="msg-wrap is-assistant" key={j}>
      <div className={`msg ${o.kind === 'error' ? 'error' : 'assistant'}`}>
        {o.kind === 'text' && !!o.text?.trim() && t && (
          <button
            className={`speak-btn${playingKey === `${t.id}-${j}` ? ' playing' : ''}`}
            title={playingKey === `${t.id}-${j}` ? '停止播放' : '朗读这条回复'}
            onClick={() => speakText(o.text!, `${t.id}-${j}`)}
          >
            {playingKey === `${t.id}-${j}` ? '⏹' : '🔊'}
          </button>
        )}
        {o.thinking && (
          // live：正在流式的这一条自动展开思考（真实的思考文字可见），
          // 封口/收尾后回落为默认折叠，用户仍可手动展开
          <details className="think-block" open={(o as { live?: boolean }).live || undefined}>
            <summary>思考过程</summary>
            <div className="think-body">{o.thinking}</div>
          </details>
        )}
        {o.text}
        {o.media && <MediaView media={o.media} />}
        {o.kind === 'error' && !o.text ? o.error : null}
        {o.usage && (
          <div className="msg-meta">
            {`用时 ${((o.usage.elapsedMs ?? 0) / 1000).toFixed(1)}s`}
            {(o.usage.promptTokens ?? 0) > 0 || (o.usage.completionTokens ?? 0) > 0
              ? ` · 输入 ${o.usage.promptTokens ?? 0} · 输出 ${o.usage.completionTokens ?? 0}`
              : ''}
            {(o.usage.completionTokens ?? 0) > 0 && (o.usage.elapsedMs ?? 0) > 0
              ? ` · ${Math.round(
                  (o.usage.completionTokens ?? 0) / ((o.usage.elapsedMs ?? 0) / 1000),
                )} tok/s`
              : ''}
          </div>
        )}
      </div>
    </div>
  )

  // ---- 锚点菜单：在 / 或 @ 后插入/补全标记 ----
  // 接受 /命令：把输入整体替换为 “/name ”，并切换到对应 mode
  const acceptSlash = (cmd: ChatCommand) => {
    const next = `/${cmd.name} `
    setInput(next)
    setMode(cmd.mode)
    setMenuDismiss(false)
    requestAnimationFrame(() => {
      const ta = inputRef.current
      if (ta) {
        ta.focus()
        const p = next.length
        ta.setSelectionRange(p, p)
        setCaret(p)
      }
    })
  }

  // 接受 @引用：把光标前的 “@digits” 替换为 “@N ”（N 为图片序号）。
  // 若处于“点击 @N 块”的替换模式（atReplaceRange 已记录区间），则替换被点的那块，
  // 而非光标前的 @（两者共用同一引用菜单）。
  const acceptAt = (fileIndex: number) => {
    const ta = inputRef.current
    if (!ta) return
    const tok = `@${fileIndex + 1}`
    if (atReplaceRange) {
      const { start, end } = atReplaceRange
      setInput((prev) => prev.slice(0, start) + tok + prev.slice(end))
      setAtReplaceRange(null)
      setMenuDismiss(false)
      requestAnimationFrame(() => {
        const p = start + tok.length
        ta.focus()
        ta.setSelectionRange(p, p)
        setCaret(p)
      })
      return
    }
    const pos = ta.selectionStart ?? input.length
    const before = input.slice(0, pos)
    const m = before.match(/@(\d*)$/)
    if (!m) return
    const start = pos - m[0].length
    // 向右吃掉紧邻的数字，把跨越光标的整条 @N 当原子块整体替换，
    // 避免“@ 与数字之间切换”时旧数字残留（如 @2 1）。
    const after = input.slice(pos)
    const rightDigits = after.match(/^\d*/)?.[0] ?? ''
    const end = pos + rightDigits.length
    const token = `@${fileIndex + 1} `
    const next = input.slice(0, start) + token + input.slice(end)
    setInput(next)
    setMenuDismiss(false)
    requestAnimationFrame(() => {
      const p = start + token.length
      ta.focus()
      ta.setSelectionRange(p, p)
      setCaret(p)
    })
  }

  // 菜单可见性（受 Esc 关闭标记控制）
  const slashToken = menuDismiss ? null : getSlashToken(input)
  const slashCmds = slashToken !== null
    ? commands.filter((c) => c.name.startsWith(slashToken.toLowerCase()))
    : []
  const slashOpen = slashToken !== null && slashCmds.length > 0
  const atToken = menuDismiss ? null : getAtToken(input, caret)
  // 替换模式（点击 @N 块）也复用同一菜单：atActive 含 atReplaceRange，atFiles 列出全部文件
  const atActive = atToken !== null || (atReplaceRange !== null && !menuDismiss)
  const atFiles = atActive
    ? atToken !== null
      ? files.map((_, i) => i).filter((i) => String(i + 1).startsWith(atToken))
      : files.map((_, i) => i)
    : []
  const atOpen = atActive && atFiles.length > 0
  const atSelClamped = Math.min(atSel, Math.max(0, atFiles.length - 1))
  const slashSelClamped = Math.min(slashSel, Math.max(0, slashCmds.length - 1))

  // 当前输入里已引用的上传项（用于引用条），按出现顺序去重
  const rawRefIdx = parseInput(input, skills).refIndices.filter((i) => i >= 0 && i < files.length)
  const refBarItems = [...new Set(rawRefIdx)]
  // 选中的引用若已不在输入里，则剔除
  const selSet = new Set(selRefs.filter((i) => refBarItems.includes(i)))
  // 只要有上传的图片（参考图）或首尾帧，就显示图床切换下拉；@引用 控制另行判断
  const hasImage =
    files.some((f) => f.kind === 'image') || (mode === 'video' && !!(firstFrame || lastFrame))

  // 光标 / 鼠标 锚定 peek：当光标落在 @N 或 /命令 标记上时，在输入框内弹出预览卡。
  // 这里算“光标版”；鼠标版由 onComposerMouseMove 写入 hoverPeek，二者共用渲染，hover 优先。
  let caretPeek: Peek | null = null
  if (!menuDismiss && inputRef.current) {
    const ta = inputRef.current
    const tokens = getTokens(input, files)
    const hit = tokens.find((t) => caret >= t.start && caret <= t.end)
    if (hit) {
      if (hit.kind === 'ref') {
        const idx = Number(input.slice(hit.start, hit.end).slice(1)) - 1
        const item = files[idx]
        if (item) {
          const c = getCaretCoordinates(ta, hit.end)
          caretPeek = {
            kind: 'ref',
            item,
            top: c.top - ta.scrollTop + c.height + 4,
            left: c.left - ta.scrollLeft,
          }
        }
      } else {
        const name = input.slice(hit.start, hit.end).slice(1).toLowerCase()
        const cmd = commands.find((c) => c.name === name)
        if (cmd) {
          const c = getCaretCoordinates(ta, hit.end)
          caretPeek = {
            kind: 'cmd',
            cmd,
            top: c.top - ta.scrollTop + c.height + 4,
            left: c.left - ta.scrollLeft,
          }
        }
      }
    }
  }
  const peek = hoverPeek ?? caretPeek

  // 整体删除：紧贴 token 边界的退格/删除，或跨 token 的选区，按原始串整段删掉。
  // 关键：中文输入法组合输入期间（isComposing）绝不拦截，交给浏览器处理，避免破坏拼音组字。
  const handleAtomicDelete = (
    e: React.KeyboardEvent<HTMLTextAreaElement>,
    isBackspace: boolean,
  ): boolean => {
    const ta = inputRef.current
    if (!ta || e.nativeEvent.isComposing) return false
    const pos = ta.selectionStart ?? 0
    const selEnd = ta.selectionEnd ?? 0
    const tokens = getTokens(input, files)

    // 有选区：若与 token 相交，把选区扩展到整块边界后再删
    if (pos !== selEnd) {
      let ns = pos
      let ne = selEnd
      let touched = false
      for (const t of tokens) {
        if (t.start < selEnd && t.end > pos) {
          ns = Math.min(ns, t.start)
          ne = Math.max(ne, t.end)
          touched = true
        }
      }
      if (!touched) return false
      e.preventDefault()
      const next = input.slice(0, ns) + input.slice(ne)
      setInput(next)
      requestAnimationFrame(() => {
        const el = inputRef.current
        if (el) {
          el.focus()
          el.setSelectionRange(ns, ns)
          setCaret(ns)
        }
      })
      return true
    }

    // 无选区：光标紧贴 token 右边界（退格）/ 左边界（删除）则整块删
    const t = isBackspace
      ? tokens.find((x) => x.end === pos)
      : tokens.find((x) => x.start === pos)
    if (!t) return false
    e.preventDefault()
    const next = input.slice(0, t.start) + input.slice(t.end)
    setInput(next)
    requestAnimationFrame(() => {
      const el = inputRef.current
      if (el) {
        el.focus()
        el.setSelectionRange(t.start, t.start)
        setCaret(t.start)
      }
    })
    return true
  }

  // 输入框按键：Backspace/Delete 先做整体删除；←/→ 把高亮当整体跳；菜单优先消费 ↑↓/Enter/Tab/Esc；否则 Enter 发送
  const onComposerKeyDown = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
    if (e.key === 'Backspace' || e.key === 'Delete') {
      if (handleAtomicDelete(e, e.key === 'Backspace')) return
    }
    // 整体移动：仅把 /命令、@N 当作一个原子块跳过；普通文字按字符逐个移动（IME 期间不拦截）
    if ((e.key === 'ArrowLeft' || e.key === 'ArrowRight') && !e.nativeEvent.isComposing) {
      const ta = inputRef.current
      if (ta) {
        const selStart = ta.selectionStart ?? 0
        const selEnd = ta.selectionEnd ?? selStart
        const right = e.key === 'ArrowRight'
        // 移动端：右移取 selEnd、左移取 selStart（有选区时即光标的激活端）
        const caret = right ? selEnd : selStart
        const tokens = getTokens(input, files, commands)
        // 字符索引是否落在某 token 内部 [t.start, t.end)
        const tokenAt = (idx: number) => tokens.find((t) => idx >= t.start && idx < t.end)
        let target: number
        if (right) {
          // 右侧字符在 token 内 → 跳到该块末尾（整块跳过）；否则前进 1 字符
          const t = tokenAt(caret)
          target = t ? t.end : Math.min(caret + 1, input.length)
        } else {
          // 左侧字符在 token 内 → 跳到该块开头；否则后退 1 字符
          if (caret > 0) {
            const t = tokenAt(caret - 1)
            target = t ? t.start : caret - 1
          } else {
            target = 0
          }
        }
        e.preventDefault()
        if (e.shiftKey) {
          // 整块选择：固定另一端，移动激活端到 target
          if (right) ta.setSelectionRange(selStart, target)
          else ta.setSelectionRange(target, selEnd)
        } else {
          ta.setSelectionRange(target, target)
        }
        setCaret(target)
        return
      }
    }
    if (slashOpen && slashCmds.length) {
      if (e.key === 'ArrowDown') {
        e.preventDefault()
        setSlashSel((s) => (s + 1) % slashCmds.length)
        return
      }
      if (e.key === 'ArrowUp') {
        e.preventDefault()
        setSlashSel((s) => (s - 1 + slashCmds.length) % slashCmds.length)
        return
      }
      if (e.key === 'Enter' || e.key === 'Tab') {
        e.preventDefault()
        acceptSlash(slashCmds[slashSelClamped])
        return
      }
      if (e.key === 'Escape') {
        e.preventDefault()
        if (atReplaceRange) {
          setAtReplaceRange(null)
          return
        }
        setMenuDismiss(true)
        return
      }
    }
    if (atOpen && atFiles.length) {
      if (e.key === 'ArrowDown') {
        e.preventDefault()
        setAtSel((s) => (s + 1) % atFiles.length)
        return
      }
      if (e.key === 'ArrowUp') {
        e.preventDefault()
        setAtSel((s) => (s - 1 + atFiles.length) % atFiles.length)
        return
      }
      if (e.key === 'Enter' || e.key === 'Tab') {
        e.preventDefault()
        acceptAt(atFiles[atSelClamped])
        return
      }
      if (e.key === 'Escape') {
        e.preventDefault()
        if (atReplaceRange) {
          setAtReplaceRange(null)
          return
        }
        setMenuDismiss(true)
        return
      }
    }
    if (e.key === 'Enter' && !e.shiftKey) {
      e.preventDefault()
      send()
    }
  }

  // 折叠态拖拽：用 Tauri 原生 startDragging 发起 OS 级拖拽（平滑、不闪）。
  const startMiniDrag = (e: ReactMouseEvent) => {
    e.preventDefault()
    getCurrentWindow()
      .startDragging()
      .catch(() => {})
  }

  // 折叠（极简）态：只保留输入一行 + 输出一行，复用同一套 send / 流式逻辑。
  if (collapsed) {
    // 折叠态输出：分轮后 outs 有多条（各轮叙述 + 结论），取最后一条**有内容**的
    const lastOut =
      [...(lastTurn?.outs ?? [])].reverse().find((o) => o.media || (o.text ?? '').trim()) ??
      null
    const outText = lastOut
      ? lastOut.media
        ? '[生成结果]'
        : lastOut.text || (busy ? '生成中…' : '')
      : busy
        ? streamText || '生成中…'
        : ''
    return (
      <div className="mini">
        <div className="mini-row mini-input-row">
          <button
            className="mini-grip"
            title="拖动移动窗口"
            onMouseDown={startMiniDrag}
          >
            ⋮⋮
          </button>
          <textarea
            className="mini-input"
            value={input}
            placeholder={ready ? '输入，Enter 发送（Shift+Enter 换行）' : '请先在设置配置模型'}
            onChange={(e) => setInput(e.target.value)}
            onPaste={onPaste}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && !e.shiftKey) {
                e.preventDefault()
                send()
              }
            }}
          />
          <button className="mini-btn" title="展开还原" onClick={() => onExitCollapse?.()}>
            ⤢
          </button>
        </div>
        <div className="mini-output">
          {outText ? outText : <span className="hint">结果会显示在这里</span>}
        </div>
      </div>
    )
  }

  // ---- 上下文切断点：以 `conversation.context_cleared_at` 为**唯一**事实源 ----
  //
  // 早于它的轮次 = 历史（默认折叠，只供查看/导出），晚于它 = 当前（参与模型上下文）。
  // **不能**靠过滤 `turns` 来"清空"：turns 是本地状态，切换会话会重新挂载，
  // 又会从后端拉回全量 —— 历史就全回来了（旧实现正是这么写的）。
  const clearedAt = conversation.context_cleared_at ?? 0
  const historyTurns = clearedAt > 0 ? turns.filter((t) => t.created_at < clearedAt) : []
  const currentTurns = clearedAt > 0 ? turns.filter((t) => t.created_at >= clearedAt) : turns

  // 一轮 = 一个体块（user → process → outs）。历史与当前共用同一份渲染。
  // 分轮消息流（§13.6）：带 round 的步骤内联到对应叙述气泡之后；
  // 无 round 的（旧数据 / 手动生图链路）保留整块「工具调用过程」折叠区。
  const renderRoundSteps = (t: Turn, round: number) => {
    const all = t.process.steps.filter((s) => s.round === round)
    if (all.length === 0) return null
    // 压缩/服务续接步骤（§16.12/§16.17）独立显示为横幅，不混进工具折叠条
    const compactSteps = all.filter((s) => s.name === 'compact' || s.name === 'retry')
    const steps = all.filter((s) => s.name !== 'compact')
    if (steps.length === 0 && compactSteps.length === 0) return null
    const totalMs = steps.reduce((a, x) => a + (x.ms ?? 0), 0)
    const k = `${t.id}-r${round}`
    // 执行中反馈（§13.11）：生成中的这一轮若有**未配对完成**的调用，自动展开 +
    // 头部显示「正在执行 X…」+ 脉冲点——长写入期间不再像卡死。
    // 配对规则（§13.12 修正）：前端把每个事件追加为独立条目（start 与 done 是两条，
    // 落库时才合并），所以不能只看「存在 start 条目」——执行完的工具 start 条目还在，
    // 会被误判成全程执行中。按工具名计数：start +1、done/error −1，正数才是真在跑。
    let runningName: string | undefined
    if (busy && t.id === activeTurnIdRef.current) {
      const counts = new Map<string, number>()
      for (const x of steps) {
        if (x.phase === 'start') counts.set(x.name, (counts.get(x.name) ?? 0) + 1)
        else if (x.phase === 'done' || x.phase === 'error')
          counts.set(x.name, (counts.get(x.name) ?? 0) - 1)
      }
      for (const x of steps) {
        if ((counts.get(x.name) ?? 0) > 0) runningName = x.name
      }
    }
    const open = expanded[k] ?? Boolean(runningName)
    const banners = compactSteps.map((c, i) => (
      <div className="msg-wrap is-assistant" key={`compact-${i}`}>
        <div
          className={`msg ${c.name === 'retry' ? 'retry-banner' : 'compact-banner'}`}
        >
          {c.name === 'retry' ? '⟳ ' : '✦ '}
          {c.error ?? c.result ?? '已压缩上下文'}
        </div>
      </div>
    ))
    if (steps.length === 0) {
      return <div key={`rb-${round}`}>{banners}</div>
    }
    return (
      <div key={`rb-${round}`}>
        {banners}
        <div className={`msg-wrap is-assistant`}>
        <div className={`msg process round-steps${runningName ? ' is-running' : ''}`}>
          <button className="conv-process-head" onClick={() => toggleExpanded(k)}>
            <span className={`conv-process-title${runningName ? ' is-running' : ''}`}>
              <IconTool />
              {runningName
                ? `正在执行 ${runningName}…`
                : steps.length === 1
                  ? `${steps[0].name}${
                      (steps[0].ms ?? 0) > 0 ? ` · ${(steps[0].ms! / 1000).toFixed(1)}s` : ''
                    }`
                  : `第 ${round} 轮 · ${steps.length} 次调用`}
            </span>
            <span className="conv-process-meta">
              {totalMs > 0 ? `${(totalMs / 1000).toFixed(1)}s` : ''}
            </span>
            <span className="conv-process-toggle">
              {expanded[k] ? <IconChevronDown /> : <IconChevronRight />}
            </span>
          </button>
          {open && (
            <div className="conv-process-body">
              {steps.map((x, j) => renderStep(x, j))}
            </div>
          )}
        </div>
        </div>
      </div>
    )
  }

  const renderTurn = (t: Turn, withDivider = false) => {
    // 流式中的正文（含思考）作为第 3 层的最后一项（结束后会正式落进 outs）
    const outs: Out[] =
      t.id === activeTurnIdRef.current && (streamText || thinkText)
        ? [
            ...t.outs,
            {
              kind: 'text',
              // 头部空白是思考阶段的心跳包残留，渲染时隐藏（落库侧后端已 trim）
              text: streamText.replace(/^\s+/, ''),
              thinking: thinkText || null,
              live: true,
            } as Out,
          ]
        : t.outs
    // 整块折叠区只装「无轮次归属」的步骤（旧数据 / 手动链路）
    const legacySteps = t.process.steps.filter((s) => s.round == null)
    return (
      <div key={t.id} data-turn-id={t.id}>
        {withDivider && (
          <div className="msg divider">
            <span className="divider-label">上下文已清空</span>
          </div>
        )}
        {/* 第 1 层：用户输入 */}
        <div className="msg-wrap is-user">
          <div className="msg user">
            {/* 非图片附件（输入框文件支持优化）：文本引用 / 落盘文件 / 视频。
                视频带抽帧缩略图；file 有落盘路径的给「打开」按钮。 */}
            {t.user.attachments?.map((a, j) => (
              <span key={`att${j}`} className="att-chip" title={a.path ?? a.name}>
                {a.thumb ? (
                  <img className="att-chip-thumb" src={a.thumb} alt={a.name} />
                ) : (
                  <IconFile />
                )}
                <span className="att-chip-name">
                  {a.name}
                  {a.truncated ? '（已截断）' : ''}
                </span>
                {a.path && (
                  <button
                    className="att-chip-open"
                    title="用系统默认程序打开"
                    onClick={() => openPathExternal(a.path!).catch((e) => notifyError(e, '打开失败'))}
                  >
                    打开
                  </button>
                )}
              </span>
            ))}
            {t.user.images?.map((src, j) => (
              <img key={j} className="attach-img" src={src} alt="附件" />
            ))}
            {t.user.text}
          </div>
          <button
            className={`msg-ref ${refs.some((x) => x.id === t.id) ? 'on' : ''}`}
            title={
              refs.some((x) => x.id === t.id) ? '取消引用' : '引用这一轮，作为下次生成的素材'
            }
            onClick={() => toggleRef(t)}
          >
            <IconUndo />
          </button>
        </div>
        {/* 第 2 层：过程（无轮次归属的步骤整块折叠；分轮步骤内联在 outs 里） */}
        {legacySteps.length > 0 && (
          <div className="msg-wrap is-assistant">
            <div className="msg process">
              <button className="conv-process-head" onClick={() => toggleExpanded(t.id)}>
                <span className="conv-process-title"><IconTool /> 工具调用过程</span>
                {/* 触发来源标记：两种模式显示样式已统一，靠它区分是谁发起的 */}
                <span className={`conv-process-tag ${t.mode === 'chat' ? 'by-agent' : 'by-manual'}`}>
                  {t.mode === 'chat' ? '模型自主调用' : '手动生成'}
                </span>
                <span className="conv-process-meta">
                  {(() => {
                    const totalMs =
                      t.process.total_ms ||
                      legacySteps.reduce((a, s) => a + (s.ms ?? 0), 0)
                    const n = legacySteps.length
                    return `${n > 0 ? `${n} 步` : ''}${
                      totalMs > 0 ? ` · ${(totalMs / 1000).toFixed(1)}s` : ''
                    }`
                  })()}
                </span>
                <span className="conv-process-toggle">
                  {expanded[t.id] ? <><IconChevronDown /> 收起</> : <><IconChevronRight /> 展开</>}
                </span>
              </button>
              {expanded[t.id] && (
                <div className="conv-process-body">
                  {legacySteps.map((s, j) => renderStep(s, j))}
                </div>
              )}
            </div>
          </div>
        )}
        {/* 第 3 层：输出结果（分轮气泡 + 该轮步骤内联，§13.6）。
            孤儿轮次（§13.9：模型中间轮只调工具不说话，没有可封口的叙述）的步骤条
            按轮号穿插到正确位置，而不是堆在末尾——否则第 2 轮会跑到最终答案后面 */}
        {(() => {
          const orphanRounds = [
            ...new Set(
              t.process.steps.filter((x) => x.round != null).map((x) => x.round as number),
            ),
          ]
            .filter((r) => !outs.some((o) => o.round === r))
            .sort((a, b) => a - b)
          const nodes: ReactNode[] = []
          let pending = [...orphanRounds]
          outs.forEach((o, j) => {
            const isFinalOut = j === outs.length - 1
            if (isFinalOut) {
              // 最终答案（含流式中的 live 伪产出）之前的全部轮次步骤都发生在答案
              // **之前**：孤儿轮 + 最终轮自己的步骤（轮内压缩/服务错误等）一律先
              // 渲染——否则会被挤到答案下面（真机反馈的顺序问题：最终答案轮号
              // N+1 与其前置步骤同轮，走通用「先 Out 后步骤」会倒序）。
              pending.forEach((r) =>
                nodes.push(
                  <Fragment key={`orphan-${r}`}>{renderRoundSteps(t, r)}</Fragment>,
                ),
              )
              pending = []
              if (o.round != null)
                nodes.push(
                  <Fragment key={`final-steps-${o.round}`}>
                    {renderRoundSteps(t, o.round)}
                  </Fragment>,
                )
            } else if (o.round != null) {
              const due = pending.filter((r) => r < (o.round ?? 0))
              due.forEach((r) =>
                nodes.push(
                  <Fragment key={`orphan-${r}`}>{renderRoundSteps(t, r)}</Fragment>,
                ),
              )
              pending = pending.filter((r) => !due.includes(r))
            }
            nodes.push(
              <Fragment key={`out-${j}`}>
                {renderOut(t, o, j)}
                {!isFinalOut && o.round != null && renderRoundSteps(t, o.round)}
              </Fragment>,
            )
          })
          pending.forEach((r) =>
            nodes.push(<Fragment key={`orphan-${r}`}>{renderRoundSteps(t, r)}</Fragment>),
          )
          return nodes
        })()}
        {/* 参数流式指示（§13.13）：模型正在组织工具调用——大写入的无声期反馈 */}
        {t.id === activeTurnIdRef.current && argsStreaming && (
          <div className="msg-wrap is-assistant">
            <div className="msg assistant toolargs-hint">
              <span className="running-dot" />
              正在组织工具调用…
            </div>
          </div>
        )}
        {t.id === lastTurn?.id && (
          <div className="msg-wrap is-assistant">
            <div className="msg assistant turn-actions">
              <button
                className="msg-ref"
                title="用同一条请求再生成一次"
                disabled={busy}
                onClick={regenerate}
              >
                ⟳
              </button>
            </div>
          </div>
        )}
      </div>
    )
  }

  return (
    <div
      className={`chat ${dragOver ? 'drag-over' : ''}`}
      onDragEnter={(e) => {
        e.preventDefault()
        dragCount.current += 1
        setDragOver(true)
      }}
      onDragOver={(e) => e.preventDefault()}
      onDragLeave={() => {
        dragCount.current -= 1
        if (dragCount.current <= 0) {
          dragCount.current = 0
          setDragOver(false)
        }
      }}
      onDrop={(e) => {
        e.preventDefault()
        dragCount.current = 0
        setDragOver(false)
        addFiles(e.dataTransfer?.files)
      }}
    >
      {/* 会话级放行徽标：有放行时显示，hover 列出工具，点击撤销全部（恢复逐次询问） */}
      {toolGrants.length > 0 && (
        <button
          className="grant-badge"
          title={`已放行（本会话内不再询问）：${toolGrants
            .map((k) => k.split('/').pop())
            .join('、')}\n点击撤销全部`}
          onClick={() => setRevokeDialog(true)}
        >
          已放行 {toolGrants.length}
        </button>
      )}
      {revokeDialog && (
        <WsDialog
          state={{
            title: '撤销本会话的全部工具放行？',
            message: '撤销后，这些工具的调用将恢复逐次询问。',
            danger: true,
            onOk: revokeAllGrants,
          }}
          onClose={() => setRevokeDialog(false)}
        />
      )}
      <div className="messages-wrap">
        {/* 计划卡（P1 计划工具组）：放在滚动区**外面**——聊天时视图常驻底部，
            放消息列表顶部会被滚出视野（真机踩过：卡片已渲染但看不见）。 */}
        {plan && (plan.goal || plan.todos.length > 0) && (
          <div className="conv-plan">
            <div className="conv-plan-head">
              <span className="conv-plan-goal">{plan.goal}</span>
              {plan.todos.length > 0 && (
                <span className="conv-plan-progress">
                  {plan.todos.filter((t) => t.status === 'done').length}/{plan.todos.length}
                </span>
              )}
              <span className="conv-plan-actions">
                {planPending && (
                  <button
                    className="plan-btn"
                    title="从第一个未完成的待办接着执行（发送一条继续指令）"
                    disabled={busy}
                    onClick={() =>
                      send(
                        '/chat 继续执行上面的计划：从第一个未完成的待办接着做，完成后继续后续步骤，每完成一步记得用 update_todo 更新状态。',
                      )
                    }
                  >
                    继续
                  </button>
                )}
                <button
                  className={`plan-btn danger${confirmAbandon ? ' confirm' : ''}`}
                  title={confirmAbandon ? '再点一次确认放弃整个计划' : '放弃整个计划（不可恢复）'}
                  onClick={abandonPlan}
                >
                  {confirmAbandon ? '确认放弃?' : '放弃'}
                </button>
              </span>
            </div>
            {plan.todos.length > 0 && (
              <ul className="conv-plan-todos">
                {plan.todos.map((t) => (
                  <li key={t.id} className={`plan-todo ${t.status}`}>
                    <span className="plan-todo-mark">
                      {t.status === 'done'
                        ? '✔'
                        : t.status === 'in_progress'
                          ? '◐'
                          : t.status === 'cancelled'
                            ? '✕'
                            : '○'}
                    </span>
                    <span className="plan-todo-text">{t.text}</span>
                  </li>
                ))}
              </ul>
            )}
          </div>
        )}
        <div className="messages" ref={listRef} onScroll={onScroll}>
        {turns.length === 0 && (
          <div className="empty">
            {ready
              ? mode === 'chat'
                ? '随便问点什么'
                : '输入描述，生成' + (mode === 'image' ? '图片' : '视频')
              : '当前能力还没配置模型，点「设置」分配一个'}
          </div>
        )}
        {/* 历史区：切点之前的轮次，默认折叠（不再发给模型，仅保留查看/导出） */}
        {historyTurns.length > 0 && (
          <div className="history-block">
            <button
              className="history-toggle"
              onClick={() => setShowHistory((v) => !v)}
              title="这些轮次不再参与模型上下文，仅保留供查看与导出"
            >
              {showHistory ? <IconChevronDown /> : <IconChevronRight />}
              上下文已清空 · 查看之前的 {historyTurns.length} 条对话
            </button>
            {showHistory && (
              <div className="history-turns">
                {historyTurns.map((t) => renderTurn(t))}
              </div>
            )}
          </div>
        )}
        {currentTurns.map((t, i) => renderTurn(t, i === 0 && clearedAt > 0))}
        </div>
        {/* 对话时间轴悬浮侧栏（workbuddy 式）：短对话不显示 */}
        {turns.length >= 6 && <ChatTimeline turns={turns} activeId={tlActive} onJump={jumpToTurn} />}
        {/* 交互卡片（工具第二批）：滚动区外常驻可见，等待用户回答时置顶展示 */}
        {pendingPresent && <PresentCard step={pendingPresent} />}
        {!atBottom && (
          <button className="scroll-bottom" onClick={scrollToBottom} title="回到底部">
            <IconArrowDown />
          </button>
        )}
      </div>

      {refs.length > 0 && (
        <div className="refs">
          <span className="refs-label">引用</span>
          {refs.map((t) => {
            const firstMedia = t.outs.find((o) => o.media)?.media
            const thumb = t.user.images?.[0] ?? mediaThumb(firstMedia)
            return (
              <span key={t.id} className="ref-chip">
                {thumb && <img src={thumb} alt="" />}
                <span className="ref-text">
                  {t.user.text
                    ? t.user.text.slice(0, 20)
                    : firstMedia
                      ? firstMedia.kind === 'url'
                        ? '生成结果'
                        : '图片'
                      : '图片'}
                </span>
                <button
                  title="移除引用"
                  onClick={() => setRefs((prev) => prev.filter((x) => x.id !== t.id))}
                >
                  ×
                </button>
              </span>
            )
          })}
        </div>
      )}

      {files.length > 0 && (
        <div className="attachments">
          {files.map((f, i) => (
            <div
              key={f.id}
              className={`attach-item ${f.kind}`}
              title="点击在输入框插入 @N 引用"
              onClick={() => insertRef(i)}
            >
              <RefThumb item={f} className="attach-thumb" />
              {f.kind !== 'image' && <span className="attach-name">{f.name}</span>}
              <button
                className="attach-x"
                onClick={(e) => {
                  e.stopPropagation()
                  removeUploaded(i)
                }}
              >
                ×
              </button>
            </div>
          ))}
        </div>
      )}

      {(hasImage || refBarItems.length > 0) && (
        <div className="ref-bar">
          <div className="ref-bar-head">
            {hasImage && (
              <select
                className="img-host-select"
                value={effectiveImageHost}
                onChange={(e) => onSelectImageHost(mode, e.target.value)}
                title={`当前模式（${mode === 'video' ? '视频' : mode === 'image' ? '绘画' : '对话'}）的图床：各模式独立保存；视频默认启用首个可用图床`}
              >
                <option value="">未启用</option>
                {config.image_hosts.map((h) => (
                  <option key={h.id} value={h.id}>
                    {h.name || '(未命名)'}
                  </option>
                ))}
              </select>
            )}
            {refBarItems.length > 0 && (
              <>
                <span className="refs-label">本次引用 @</span>
            <label className="ref-all">
              <input
                type="checkbox"
                checked={selSet.size === refBarItems.length}
                onChange={(e) => setSelRefs(e.target.checked ? [...refBarItems] : [])}
              />
              全选
            </label>
            <button
              className="ref-act"
              disabled={selSet.size === 0}
              onClick={() => {
                const set = new Set(selSet)
                setInput((prev) =>
                  rewriteRefTokens(prev, filesRef.current, (idx) => (set.has(idx) ? null : idx)),
                )
                setSelRefs([])
              }}
            >
              删除选中
            </button>
            <button
              className="ref-act"
              disabled={selSet.size === 0}
              onClick={() => setShowReplace((v) => !v)}
            >
              替换为
            </button>
            {showReplace && selSet.size > 0 && (
              <div className="ref-replace-menu">
                {files.map((f, i) => (
                  <div
                    key={f.id}
                    className="ref-replace-item"
                    onClick={() => {
                      const set = new Set(selSet)
                      setInput((prev) =>
                        rewriteRefTokens(prev, filesRef.current, (idx) => (set.has(idx) ? i : idx)),
                      )
                      setShowReplace(false)
                      setSelRefs([])
                    }}
                  >
                    @{i + 1} · {f.name}
                  </div>
                ))}
              </div>
            )}
            </>
            )}
          </div>
          {refBarItems.length > 0 && (
            <div className="ref-bar-items">
              {refBarItems.map((i) => (
              <label key={i} className={`ref-manage-chip ${selSet.has(i) ? 'on' : ''}`}>
                <input
                  type="checkbox"
                  checked={selSet.has(i)}
                  onChange={(e) =>
                    setSelRefs((prev) =>
                      e.target.checked ? [...new Set([...prev, i])] : prev.filter((x) => x !== i),
                    )
                  }
                />
                <RefThumb item={files[i]} className="ref-manage-thumb" />
                <span className="ref-manage-name">
                  @{i + 1} {files[i].name}
                </span>
              </label>
            ))}
            </div>
          )}
        </div>
      )}

      {mode === 'video' && (
        <div className="video-opts">
          <div className="opt-row">
            <button className="icon-btn" onClick={() => setShowVideoOpts((v) => !v)}>
              {showVideoOpts ? '收起参数' : '生成参数'}
            </button>
            <span className="hint">
              {sizeHint(vRes, vRatio, 'edge', 'video')} · {vSeconds}s
            </span>
          </div>

          {/* 生成模式：智能参考（无图=文生 / 有图=参考） 与 首尾帧 */}
          <div className="opt-row">
            <button
              className={`mode-btn ${vGenMode === 'auto' ? 'active' : ''}`}
              onClick={() => setVGenMode('auto')}
              title="没有图就是文生视频；带参考图就是参考生视频"
            >
              智能参考
            </button>
            <button
              className={`mode-btn ${vGenMode === 'keyframe' ? 'active' : ''}`}
              onClick={() => setVGenMode('keyframe')}
              title="用首帧/尾帧控制视频的起始与结束画面"
            >
              首尾帧
            </button>
          </div>

          {/* 仅首尾帧模式出现两个独立槽位；其它模式与原来一致 */}
          {vGenMode === 'keyframe' && (
            <div className="frame-slots">
              <div className="frame-slot">
                <span className="frame-slot-label">首帧</span>
                {firstFrame ? (
                  <>
                    <img className="frame-slot-thumb" src={firstFrame} alt="首帧" />
                    <button className="btn-sm" onClick={() => setFirstFrameSlot(null)}>
                      移除
                    </button>
                  </>
                ) : (
                  <button className="btn-sm" onClick={() => firstFrameInputRef.current?.click()}>
                    选择图片
                  </button>
                )}
              </div>
              <div className="frame-slot">
                <span className="frame-slot-label">尾帧</span>
                {lastFrame ? (
                  <>
                    <img className="frame-slot-thumb" src={lastFrame} alt="尾帧" />
                    <button className="btn-sm" onClick={() => setLastFrameSlot(null)}>
                      移除
                    </button>
                  </>
                ) : (
                  <button className="btn-sm" onClick={() => lastFrameInputRef.current?.click()}>
                    选择图片
                  </button>
                )}
              </div>
              <div className="hint">两者至少提供一个；都给则由首帧过渡到尾帧（与参考图互斥）。</div>
              <input
                ref={firstFrameInputRef}
                type="file"
                accept="image/*"
                style={{ display: 'none' }}
                onChange={(e) => {
                  const f = e.target.files?.[0]
                  if (f) readImageFile(f, setFirstFrameSlot)
                  e.target.value = ''
                }}
              />
              <input
                ref={lastFrameInputRef}
                type="file"
                accept="image/*"
                style={{ display: 'none' }}
                onChange={(e) => {
                  const f = e.target.files?.[0]
                  if (f) readImageFile(f, setLastFrameSlot)
                  e.target.value = ''
                }}
              />
            </div>
          )}

          {showVideoOpts && (
            <>
              {renderMediaOpts(
                'video',
                vRes,
                setVRes,
                vRatio,
                setVRatio,
                undefined,
                undefined,
                vGenMode === 'keyframe' ? !!(firstFrame || lastFrame) : files.length > 0,
              )}
              <div className="slot-row">
                <label>时长</label>
                <input
                  type="number"
                  min={1}
                  max={15}
                  value={vSeconds}
                  onChange={(e) =>
                    setVSeconds(Math.min(15, Math.max(1, Number(e.target.value) || 1)))
                  }
                />
                <span className="hint">秒</span>
              </div>
            </>
          )}
        </div>
      )}

      {mode === 'image' && (
        <div className="video-opts">
          <div className="opt-row">
            <button className="icon-btn" onClick={() => setShowImageOpts((v) => !v)}>
              {showImageOpts ? '收起参数' : '生成参数'}
            </button>
            <span className="hint">{sizeHint(iMp, iRatio, iMode)}</span>
          </div>

          {showImageOpts &&
            renderMediaOpts('image', iMp, setIMp, iRatio, setIRatio, iMode, setIMode, files.length > 0)}
        </div>
      )}

      <div className="composer">
        <div
          className="composer-resizer"
          title="拖拽调整输入框高度"
          onMouseDown={startComposerResize}
          onDoubleClick={() => {
            setComposerH(140)
            localStorage.setItem('composer-height', '140')
          }}
        />
        {/* 锚点菜单：/ 命令 与 @ 引用，锚定在输入框上方 */}
        {slashOpen && (
          <div className="cmd-menu">
            {slashCmds.map((c, i) => (
              <div
                key={c.name}
                className={`cmd-item ${i === slashSelClamped ? 'on' : ''}`}
                onMouseEnter={() => setSlashSel(i)}
                onMouseDown={(e) => {
                  e.preventDefault()
                  acceptSlash(c)
                }}
              >
                <span className="cmd-name">/{c.name}</span>
                <span className="cmd-desc">{c.desc}</span>
              </div>
            ))}
          </div>
        )}
        {atOpen && (
          <div className="cmd-menu at-menu">
            {atFiles.map((i, k) => (
              <div
                key={i}
                className={`cmd-item ${k === atSelClamped ? 'on' : ''}`}
                onMouseEnter={() => setAtSel(k)}
                onMouseDown={(e) => {
                  e.preventDefault()
                  acceptAt(i)
                }}
              >
                <RefThumb item={files[i]} className="cmd-thumb" />
                <span className="cmd-name">@{i + 1}</span>
                <span className="cmd-desc">{files[i].name}</span>
              </div>
            ))}
          </div>
        )}
        <div className="composer-input-wrap" ref={wrapRef} style={{ height: composerH }}>
          <div className="input-backdrop" aria-hidden="true" ref={backdropRef}>
            {input ? highlightTokens(input, files, commands) : ''}
          </div>
          <textarea
            ref={inputRef}
            value={input}
            placeholder={
              ready
                ? mode === 'chat'
                  ? '输入消息，Enter 发送（/ 命令 · @ 引用文件）'
                  : '描述你想要的内容…（/ 命令 · @ 引用文件）'
                : '请先到设置里配置该能力的模型'
            }
            onChange={(e) => {
              setInput(e.target.value)
              setMenuDismiss(false)
              setAtReplaceRange(null)
              syncCaret()
            }}
            onPaste={onPaste}
            onKeyDown={onComposerKeyDown}
            onKeyUp={syncCaret}
            onSelect={syncCaret}
            onClick={(e) => {
              syncCaret()
              const ta = inputRef.current
              if (!ta || !input) {
                setAtReplaceRange(null)
                return
              }
              // 点击落在某条 @N 高亮块上 → 复用与打字 @ 相同的引用菜单做单条替换
              const hit = hitTokenAt(ta, input, files, e.clientX, e.clientY)
              if (hit && hit.kind === 'ref') {
                setMenuDismiss(false)
                setAtReplaceRange({ start: hit.start, end: hit.end })
              } else {
                setAtReplaceRange(null)
              }
            }}
            onMouseMove={(e) => {
              const ta = inputRef.current
              if (!ta || menuDismiss) {
                setHoverPeek(null)
                return
              }
              const hit = hitTokenAt(ta, input, files, e.clientX, e.clientY)
              if (!hit) {
                setHoverPeek(null)
                return
              }
              const wr = wrapRef.current?.getBoundingClientRect()
              const top = wr ? e.clientY - wr.top + 18 : 0
              const left = wr ? e.clientX - wr.left : 0
              if (hit.kind === 'ref') {
                const idx = Number(input.slice(hit.start, hit.end).slice(1)) - 1
                const item = files[idx]
                if (item) setHoverPeek({ kind: 'ref', item, top, left })
              } else {
                const name = input.slice(hit.start, hit.end).slice(1).toLowerCase()
                const cmd = commands.find((c) => c.name === name)
                if (cmd) setHoverPeek({ kind: 'cmd', cmd, top, left })
              }
            }}
            onMouseLeave={() => setHoverPeek(null)}
            onScroll={(e) => {
              if (backdropRef.current) backdropRef.current.scrollTop = e.currentTarget.scrollTop
            }}
          />
          {peek && (
            <div
              className="ref-peek"
              style={{ top: peek.top, left: peek.left }}
              onMouseDown={(e) => e.preventDefault()}
            >
              {peek.kind === 'ref' ? (
                <>
                  <RefThumb item={peek.item} className="ref-peek-thumb" />
                  <div className="ref-peek-body">
                    <div className="ref-peek-name">{peek.item.name}</div>
                    {peek.item.kind === 'text' && (
                      <>
                        <pre className="ref-peek-text">{peek.item.data?.slice(0, 240)}</pre>
                        {peek.item.truncated && (
                          <div className="ref-peek-hint">已截断（超过 256KB，仅发前 256KB）</div>
                        )}
                      </>
                    )}
                    {peek.item.kind === 'image' && (
                      <div className="ref-peek-hint">
                        图片{peek.item.size ? ' · ' + Math.round(peek.item.size / 1024) + 'KB' : ''}
                      </div>
                    )}
                    {peek.item.kind === 'file' && (
                      <div className="ref-peek-hint">
                        文件{peek.item.size ? ` · ${formatWsSize(peek.item.size)} · 发送时保存到工作空间 files/` : ''}
                      </div>
                    )}
                  </div>
                </>
              ) : (
                <div className="ref-peek-body">
                  <div className="ref-peek-name">/{peek.cmd.name}</div>
                  <div className="ref-peek-hint">
                    {peek.cmd.label} · {peek.cmd.desc}
                  </div>
                </div>
              )}
            </div>
          )}
        </div>
        <div className="composer-row">
          <div className="mode-icon-group">
            {(
              [
                ['chat', '对话', <ModeChatIcon key="chat" />],
                ['image', '绘画', <ModeImageIcon key="image" />],
                ['video', '视频', <ModeVideoIcon key="video" />],
              ] as Array<[Mode, string, ReactNode]>
            ).map(([m, label, icon]) => (
              <button
                key={m}
                className={`mode-icon-btn ${mode === m ? 'active' : ''}`}
                title={label}
                aria-label={label}
                aria-pressed={mode === m}
                onClick={() => setMode(m)}
              >
                {icon}
              </button>
            ))}
            {/* 编辑本对话系统提示词的入口不在这里：左侧「对话」tab 每条会话的 ✎ 就是
                （编辑标题 + 系统提示词），「提示词」tab 也能直接应用模板 —— 这里不必重复第三份 */}
            <button
              className="mode-icon-btn"
              title="清空上下文（历史折叠保留，可展开查看）"
              aria-label="清空上下文"
              onClick={clearChat}
            >
              <IconTrash />
            </button>
          </div>
          <div className="composer-right">
            <select
              className="mode-model"
              title="切换该能力使用的模型"
              value={cap?.slots.length ? String(Math.min(cap.active, cap.slots.length - 1)) : ''}
              disabled={!cap?.slots.length || busy}
              onChange={(e) => onSwitchSlot(capKey, Number(e.target.value))}
            >
              {!cap?.slots.length && <option value="">未配置</option>}
              {(cap?.slots ?? []).map((s, i) => (
                <option key={i} value={String(i)}>
                  {provLabel(s.provider_id) ? `${provLabel(s.provider_id)} · ${modelName(s.model)}` : modelName(s.model)}
                </option>
              ))}
            </select>
            {/* 生成中：发送键原地变成停止键。点了只是请求停止，已生成的内容照常保留 */}
            {busy ? (
              <button className="send-btn stop" onClick={stopTurn} title="停止生成">
                <StopIcon />
              </button>
            ) : (
              <>
                {!recState ? (
                  <button
                    className="mic-btn"
                    title="语音输入（点击开始录音，再点停止并转写进输入框）"
                    onClick={toggleRecording}
                  >
                    🎤
                  </button>
                ) : (
                  <button
                    className={`mic-btn${recState === 'rec' ? ' rec' : ''}`}
                    title={recState === 'rec' ? '停止录音并转写' : '转写中…'}
                    onClick={toggleRecording}
                  >
                    ⏹
                  </button>
                )}
                <button
                  className="send-btn"
                  onClick={() => send()}
                  disabled={!input.trim()}
                  title="发送"
                >
                  <SendIcon />
                </button>
              </>
            )}
          </div>
        </div>
      </div>

      {/* 危险工具审批：后端在真正执行之前弹这里；不处理会在 120 秒后按拒绝处理 */}
      {approveReq && (
        <div className="approve-mask">
          <div className="approve-box">
            <div className="approve-title">
              模型请求调用工具 <code>{approveReq.name}</code>
            </div>
            <div className="approve-hint">
              该工具已勾选「调用前征求确认」。确认入参无误后再放行——
              它会真正执行（可能访问外网或读写文件）。
            </div>
            <pre className="approve-args">{prettyArgs(approveReq.arguments)}</pre>
            <div className="approve-actions">
              <button
                className="btn"
                onClick={() => {
                  approveTool(approveReq.id, false).catch((e) => console.error(e))
                  setApproveReq(null)
                }}
              >
                拒绝
              </button>
              <button
                className="btn grant"
                title="本会话内该工具不再询问（任意参数）；重启后恢复询问"
                onClick={() => {
                  approveTool(approveReq.id, true, true).catch((e) => console.error(e))
                  setToolGrants((prev) =>
                    prev.includes(approveReq.name) ? prev : [...prev, approveReq.name],
                  )
                  setApproveReq(null)
                }}
              >
                本会话内允许
              </button>
              <button
                className="btn primary"
                onClick={() => {
                  approveTool(approveReq.id, true).catch((e) => console.error(e))
                  setApproveReq(null)
                }}
              >
                允许执行
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  )
}

// ---- 交互卡片（工具第二批 present_interactive）----
// 常驻渲染在消息滚动区与输入区之间（与计划卡同理：埋进可折叠的过程明细，用户看不到）。
// 答复经 resolve_interactive 回给阻塞中的工具；提交后本地立即回显，工具返回后
// done 步骤到达、pendingPresent 变 null，卡片消失，过程明细里留「用户答复：…」一行。
// 超时/会话已换/重复提交时 resolve 会报「已失效」，卡片置灰并引导回输入框。
function PresentCard({ step }: { step: Step }) {
  const [text, setText] = useState('')
  const [picked, setPicked] = useState<number[]>([])
  const [submitted, setSubmitted] = useState<string | null>(null)
  const [err, setErr] = useState('')
  const payload = (() => {
    const raw = (step.args as Record<string, unknown> | null)?.arguments
    try {
      return JSON.parse(String(raw)) as {
        present_id?: string
        title?: string
        content?: string
        interaction?: { type?: string; prompt?: string; options?: string[] }
      }
    } catch {
      return null
    }
  })()
  if (!payload?.present_id) return null
  const it = payload.interaction
  const submit = async (answer: string) => {
    try {
      await resolveInteractive(payload.present_id!, answer)
      setSubmitted(answer)
    } catch (e) {
      setErr(String(e))
    }
  }
  return (
    <div className="present-card">
      {payload.title && <div className="present-title">{payload.title}</div>}
      <div className="present-content">{payload.content}</div>
      {submitted !== null ? (
        <div className="present-answered">已答复：{submitted}（等待模型继续…）</div>
      ) : err ? (
        <div className="present-stale">卡片已失效（{err}）。可直接在下方输入框回复。</div>
      ) : it ? (
        <div className="present-interaction">
          <div className="present-prompt">{it.prompt}</div>
          {it.type === 'select' && (
            <div className="present-options">
              {(it.options ?? []).map((o, i) => (
                <button key={i} className="present-opt" onClick={() => submit(o)}>
                  {o}
                </button>
              ))}
            </div>
          )}
          {it.type === 'multiselect' && (
            <>
              <div className="present-options">
                {(it.options ?? []).map((o, i) => (
                  <button
                    key={i}
                    className={`present-opt${picked.includes(i) ? ' picked' : ''}`}
                    onClick={() =>
                      setPicked((p) => (p.includes(i) ? p.filter((x) => x !== i) : [...p, i]))
                    }
                  >
                    {picked.includes(i) ? '✓ ' : ''}
                    {o}
                  </button>
                ))}
              </div>
              <button
                className="present-submit"
                disabled={picked.length === 0}
                onClick={() => submit(picked.map((i) => (it.options ?? [])[i]).join('、'))}
              >
                提交（已选 {picked.length} 项）
              </button>
            </>
          )}
          {it.type === 'text' && (
            <div className="present-textrow">
              <input
                className="present-input"
                value={text}
                autoFocus
                placeholder="输入你的回答，Enter 提交"
                onChange={(e) => setText(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === 'Enter' && text.trim()) {
                    e.preventDefault()
                    submit(text.trim())
                  }
                }}
              />
              <button
                className="present-submit"
                disabled={!text.trim()}
                onClick={() => submit(text.trim())}
              >
                提交
              </button>
            </div>
          )}
        </div>
      ) : (
        <div className="present-waiting">等待中…模型看完这张卡片会继续。</div>
      )}
    </div>
  )
}

// ---- 对话时间轴悬浮侧栏（workbuddy 式）----
// 收起态是聊天区右缘一根细条（几乎不可见）；悬浮展开 230px 面板，独立滚动
// 浏览全部轮次，移出 200ms 后自动收回（防抖防闪）。条目 = 序号 + 时间 +
// 用户输入首行预览；点击平滑跳到该轮；当前视口所在轮高亮（activeId 由
// ChatView 的 onScroll 联动计算）。
function ChatTimeline({
  turns,
  activeId,
  onJump,
}: {
  turns: Turn[]
  activeId: string | null
  onJump: (id: string) => void
}) {
  const [open, setOpen] = useState(false)
  const closeTimer = useRef(0)
  const enter = () => {
    window.clearTimeout(closeTimer.current)
    setOpen(true)
  }
  const leave = () => {
    window.clearTimeout(closeTimer.current)
    closeTimer.current = window.setTimeout(() => setOpen(false), 200)
  }
  useEffect(() => () => window.clearTimeout(closeTimer.current), [])
  const fmt = (ms: number) => {
    const d = new Date(ms)
    return `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`
  }
  const preview = (t: Turn) => {
    const first = (t.user.text || '').split('\n').find((l) => l.trim())?.trim() ?? ''
    if (first) return first
    if (t.user.images?.length) return '[图片]'
    if (t.user.attachments?.length) return '[附件]'
    return '（无文本）'
  }
  return (
    <div className={`tl-wrap${open ? ' open' : ''}`} onMouseEnter={enter} onMouseLeave={leave}>
      <div className="tl-rail" />
      <div className="tl-panel">
        <div className="tl-head">时间轴 · {turns.length} 轮</div>
        <div className="tl-list">
          {turns.map((t, i) => (
            <button
              key={t.id}
              className={`tl-item${t.id === activeId ? ' active' : ''}`}
              onClick={() => onJump(t.id)}
            >
              <span className="tl-idx">#{i + 1}</span>
              <span className="tl-time">{fmt(t.created_at)}</span>
              <span className="tl-text">{preview(t)}</span>
            </button>
          ))}
        </div>
      </div>
    </div>
  )
}

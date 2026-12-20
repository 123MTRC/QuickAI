import { useEffect, useRef, useState } from 'react'
import { open as openFileDialog } from '@tauri-apps/plugin-dialog'
import { modelName } from '../utils'
import { notify, notifyError } from '../lib/notify'
import { IconX } from './icons'
import { Field } from './Field'
import {
  CAP_LABEL,
  isPluginProvider,
  listModels,
  listPluginModels,
  listTools,
  rescanPlugins,
  savePluginConfig,
  startPlugin,
  stopPlugin,
  type PluginStatus,
  type ToolInfo,
  saveConfig,
  setDataDir,
  setToolConfig,
  exportConversations,
  createBackup,
  portableMode,
  setDialogOpen,
  SLOT_TARGETS,
  type AgentConfig,
  type AppConfig,
  type Capability,
  type CapKey,
  type ImageHostConfig,
  type UiField,
  type ProviderConfig,
  type SlotRef,
  type SlotTarget,
  SHORTCUT_DEFAULTS,
  SHORTCUT_LABELS,
} from '../lib/api'

import HostsSection from './settings/HostsSection'
import ToolsSection from './settings/ToolsSection'
import HotkeySection from './settings/HotkeySection'
import StorageSection from './settings/StorageSection'
import VoiceSection from './settings/VoiceSection'
import BehaviorSection from './settings/BehaviorSection'
import { type RightGroupId } from './settings/rightTabs'

const ALL_CAPS = ['chat', 'vision', 'image', 'video', 'embedding']

// 把存储用的快捷键（如 "Ctrl+Alt+KeyA"、"Alt+Space"）转成更易读的中文/符号展示

const emptyProvider = (): ProviderConfig => ({
  id: `p_${Date.now().toString(36)}`,
  name: '',
  base_url: '',
  api_key: '',
  capabilities: ['chat'],
})

// 整个程序生命周期内只自动扫描一次（首次打开设置时触发）；之后直到程序退出都不再自动扫，
// 排查问题才靠手动「重新扫描插件」按钮。模块级变量随进程存活，程序退出自然重置。
let scannedThisSession = false

export default function SettingsView({
  config,
  pluginStatus,
  onSaved,
  onOpenLog,
  group,
}: {
  config: AppConfig
  pluginStatus: PluginStatus[]
  onSaved: (c: AppConfig) => void
  onOpenLog: (providerId: string) => void
  /** 只渲染该分类的区块；不传 = 全渲染（整屏设置页） */
  group?: RightGroupId
}) {
  const [draft, setDraft] = useState<AppConfig>(config)
  // 追踪 App 传来的最新配置：autosave 回传时用它里面的工作空间字段，
  // 避免拿 draft 里那份「挂载时刻」的陈旧快照去覆盖 Tab 的数据。
  const configRef = useRef<AppConfig>(config)
  useEffect(() => {
    configRef.current = config
  }, [config])
  const [editing, setEditing] = useState<ProviderConfig | null>(null)
  const [hostEditing, setHostEditing] = useState<ImageHostConfig | null>(null)
  // 只用到 setter（测试连通性时标记"正在测哪个"），值本身没人读 —— 用占位避免未使用告警
  const [, setTesting] = useState<string | null>(null)
  const [models, setModels] = useState<Record<string, string[]>>({})
  const [testErr, setTestErr] = useState<Record<string, string>>({})
  // 不做能力猜测：由用户指定填入哪个槽
  const [fillTarget, setFillTarget] = useState<SlotTarget>('chat')
  const [modelFilter, setModelFilter] = useState('')
  // 插件 provider 的可选模型（其插件目录 models/ 下的文件名）
  const [pluginModels, setPluginModels] = useState<Record<string, string[]>>({})
  // 快捷键捕获中：点击方框后进入，按下组合键即记录
  const [recording, setRecording] = useState(false)
  const [recordingAction, setRecordingAction] = useState<string | null>(null)
  // 内容库当前所在目录；空串表示用默认的应用数据目录
  const [dataDirPath, setDataDirPath] = useState(draft.data_dir ?? '')
  // 便携模式：数据目录由启动脚本的环境变量 QUICKAI_HOME 指定，此处改不动
  const [portable, setPortable] = useState(false)
  useEffect(() => {
    portableMode()
      .then(setPortable)
      .catch(() => setPortable(false))
  }, [])

  // 更改内容库目录：选文件夹 → 后端搬 conversations.db + skills/ + prompts/ 并切换（无需重启）
  const pickDataDir = async () => {
    // 原生对话框会让主窗口失焦，先抑制"失焦自动隐藏"
    setDialogOpen(true).catch(() => {})
    try {
      const picked = await openFileDialog({ multiple: false, directory: true })
      const dir = Array.isArray(picked) ? picked[0] : picked
      if (!dir) return
      const next = await setDataDir(dir)
      setDataDirPath(dir)
      setDraft((d) => ({ ...d, data_dir: dir }))
      notify(`内容库已迁移到 ${next}`)
    } catch (e) {
      notifyError(e, '更改内容库目录失败')
    } finally {
      setDialogOpen(false).catch(() => {})
    }
  }

  // 导出全部对话：清空上下文不丢记录，随时能整体导出成可读文本（备份 / 知识库归档）
  const exportAll = async () => {
    setDialogOpen(true).catch(() => {})
    try {
      const picked = await openFileDialog({ multiple: false, directory: true })
      const dir = Array.isArray(picked) ? picked[0] : picked
      if (!dir) return
      const n = await exportConversations(dir)
      notify(`已导出 ${n} 条对话到 ${dir}`)
    } catch (e) {
      notifyError(e, '导出对话失败')
    } finally {
      setDialogOpen(false).catch(() => {})
    }
  }

  // 一键备份：对话库 + 设置 + 技能 + 提示词，原样拷一份。
  // 与「导出 Markdown」不同：导出的 md 只能给人看、不可导回；备份放回数据目录应用照常读写。
  // 后端会在拷贝前把 WAL 落回主库，所以拷出来的单个 conversations.db 就是完整的。
  const backupAll = async () => {
    setDialogOpen(true).catch(() => {})
    try {
      const picked = await openFileDialog({ multiple: false, directory: true })
      const dir = Array.isArray(picked) ? picked[0] : picked
      if (!dir) return
      const dest = await createBackup(dir)
      notify(`备份已保存到 ${dest}`)
    } catch (e) {
      notifyError(e, '创建备份失败')
    } finally {
      setDialogOpen(false).catch(() => {})
    }
  }

  const resetDataDir = async () => {
    try {
      const next = await setDataDir(null)
      setDataDirPath('')
      setDraft((d) => ({ ...d, data_dir: null }))
      notify(`内容库已回到默认位置：${next}`)
    } catch (e) {
      notifyError(e, '恢复默认目录失败')
    }
  }

  // 整个程序生命周期只自动扫描一次目录（rescanPlugins + 插件模型候选），
  // 之后直到退出都不再自动扫，排查问题才靠手动「重新扫描插件」按钮（doRescan）。
  // 但工具列表只是内存读取（内置 + 插件清单），开销极小，每次打开都刷新——
  // 否则组件卸载后 tools 状态归零、而"每会话一次"的扫描又被跳过，会一直显示"没有工具"。
  useEffect(() => {
    refreshTools()
    if (scannedThisSession) return
    scannedThisSession = true
    doRescan()
  }, [])

  // 插件运行状态（由 App 经插件状态事件实时传入；本组件不再自行扫描）
  const [starting, setStarting] = useState<string | null>(null)
  const [startErr, setStartErr] = useState<Record<string, string>>({})
  // 可用工具（内置 + 插件声明的）：「工具」模块据此展示并单独开关
  const [tools, setTools] = useState<ToolInfo[]>([])
  const refreshTools = () => {
    listTools()
      .then(setTools)
      .catch(() => setTools([]))
  }

  const doStart = async (providerId: string) => {
    setStarting(providerId)
    setStartErr((e) => ({ ...e, [providerId]: '' }))
    try {
      // 先把当前设置（含刚填的 exe 路径）落盘，后端才看得到
      await saveConfig(draft)
      await startPlugin(providerId)
    } catch (e) {
      setStartErr((err) => ({ ...err, [providerId]: String(e) }))
    } finally {
      setStarting(null)
    }
  }

  // 跟随启动已挪到各插件自己的配置里（config.json 的 plugin_cfg[插件id].autostart）

  const statusOf = (providerId: string) =>
    pluginStatus.find((s) => s.provider_id === providerId)
  const pluginReady = (providerId: string) => statusOf(providerId)?.ready ?? false
  const pluginRunning = (providerId: string) => statusOf(providerId)?.running ?? false
  const pluginState = (providerId: string) => {
    const s = statusOf(providerId)
    if (!s) return ''
    return s.ready ? 'ok' : s.running ? 'busy' : ''
  }
  // 插件是否处于“已启动”状态（进程在跑，或端口已能连上）
  const pluginActive = (providerId: string) => pluginRunning(providerId) || pluginReady(providerId)

  // 插件配置值的本地草稿（保存时写进 APP 配置的 plugin_cfg，即 config.json）；
  // 按字段键值存，不关心具体插件；插件目录只保留默认值、全程只读
  const [pluginDraft, setPluginDraft] = useState<Record<string, Record<string, unknown>>>({})

  // 按插件自己的 config_ui 计算初始草稿：普通字段回显 config 当前值，
  // 带 capability 的字段（如模型）从对应能力槽取当前值。
  const initCfg = (providerId: string): Record<string, unknown> => {
    const s = statusOf(providerId)
    const init: Record<string, unknown> = {}
    if (s) {
      for (const f of s.config_ui) {
        if (f.key in s.config) {
          // 字段自身的值一律以插件当前生效的 runtime 为准（plugin.json 默认值 + 用户配置覆盖）。
          // 不能因为字段带 capability 就用能力槽的值覆盖——例如 mmproj 存的是视觉投影
          // 文件路径，而写入能力槽的是底座模型；混用会把 mmproj 污染成底座模型，
          // 导致 llama-server 加载 CLIP 失败直接退出（界面就一直显示「启动中」）。
          init[f.key] = s.config[f.key]
        } else if (f.capability) {
          // model 是运行时参数、不进插件配置，它的当前值只能从能力槽回显
          const slot = (draft[f.capability as CapKey]?.slots ?? []).find(
            (x) => x.provider_id === providerId,
          )
          init[f.key] = slot?.model ?? ''
        }
      }
    }
    return init
  }

  // 取出某插件的编辑草稿；首次打开时按 config_ui 通用初始化
  const pluginCfg = (providerId: string): Record<string, unknown> =>
    pluginDraft[providerId] ?? initCfg(providerId)

  const setPluginCfg = (providerId: string, key: string, value: unknown) =>
    setPluginDraft((d) => ({
      ...d,
      [providerId]: { ...(d[providerId] ?? initCfg(providerId)), [key]: value },
    }))

  // 把某 provider 在指定能力槽里唯一绑定到某个模型（替换旧的、设为当前生效）
  const setProviderSlot = (
    cap: Capability | undefined,
    providerId: string,
    model: string,
  ): Capability => {
    const rest = (cap?.slots ?? []).filter((s) => s.provider_id !== providerId)
    return { slots: [...rest, { provider_id: providerId, model }], active: rest.length }
  }

  // 把某 provider 从指定能力槽里移除（切换/清除模型时清理旧的）
  const removeProviderSlot = (
    cap: Capability | undefined,
    providerId: string,
  ): Capability => {
    const slots = (cap?.slots ?? []).filter((s) => s.provider_id !== providerId)
    const active = Math.min(cap?.active ?? 0, Math.max(0, slots.length - 1))
    return { slots, active }
  }

  // 通用文件选择器：供任意 config_ui 里 type=file 的字段使用
  const pickFile = async (providerId: string, key: string) => {
    // 打开原生对话框会让主窗口失焦；若开启了“失焦自动隐藏”会把设置面板藏到托盘后面，
    // 故先通知后端抑制自动隐藏，关闭后再恢复
    setDialogOpen(true).catch(() => {})
    try {
      const picked = await openFileDialog({ multiple: false, directory: false })
      if (typeof picked === 'string' && picked) {
        setPluginCfg(providerId, key, picked)
      }
    } finally {
      setDialogOpen(false).catch(() => {})
    }
  }

  // 编辑按钮自切换：第一次点展开，再点一次即保存
  const toggleEdit = async (p: ProviderConfig) => {
    if (editing && editing.id === p.id) {
      if (isPluginProvider(p.id)) {
        await savePluginEditing(p.id)
      } else {
        upsertProvider(editing)
      }
      return
    }
    if (isPluginProvider(p.id)) {
      // 打开编辑时用当前状态初始化草稿（按 config_ui 通用生成）
      setPluginDraft((d) => ({ ...d, [p.id]: pluginCfg(p.id) }))
    }
    setEditing(p)
  }

  // 插件配置保存：面板值存进 APP 配置（config.json），并把新值应用到插件运行态；
  // 能力联动由 config_ui 的 capability 声明驱动，通用处理
  const savePluginEditing = async (providerId: string) => {
    try {
      const cfg = pluginCfg(providerId)
      // 副作用：把面板值应用到插件运行态，运行中且启动参数变了才重启。
      // 这里不落盘——后端只负责应用与重启，并把整理好的面板值回传给我们。
      const res = await savePluginConfig(providerId, cfg)
      const pid = providerId.startsWith('plugin:') ? providerId.slice(7) : providerId

      // 与 API 服务的 upsertProvider / 图床的 upsertHost 同一套：
      // 只把面板值提交进 draft.plugin_cfg，落盘交给已有的防抖 saveConfig（未变就不写）。
      setDraft((d) => {
        let next: AppConfig = { ...d }
        // 通用能力联动：声明了 capability 的字段，当其自身有值时，
        // 把 value_from（默认本字段）的值写/清到对应能力槽。主程序不写任何插件专属分支。
        for (const f of statusOf(providerId)?.config_ui ?? []) {
          if (!f.capability) continue
          const trigger = ((cfg[f.key] as string) || '').trim()
          const srcKey = f.value_from ?? f.key
          const val = ((cfg[srcKey] as string) || '').trim()
          const cap = next[f.capability as CapKey]
          const before = cap?.slots.find((x) => x.provider_id === providerId)?.model ?? ''
          if (trigger && val && val !== before) {
            next[f.capability as CapKey] = setProviderSlot(cap, providerId, val)
          } else if (!trigger && before) {
            next[f.capability as CapKey] = removeProviderSlot(cap, providerId)
          }
        }
        next = { ...next, plugin_cfg: { ...(next.plugin_cfg ?? {}), [pid]: res.cfg } }
        return next
      })

      setEditing(null)
    } catch (e) {
      notifyError(e, '保存插件配置失败')
    }
  }

  const doStop = async (providerId: string) => {
    setStarting(providerId)
    setStartErr((e) => ({ ...e, [providerId]: '' }))
    try {
      await stopPlugin(providerId)
    } catch (e) {
      setStartErr((err) => ({ ...err, [providerId]: String(e) }))
    } finally {
      setStarting(null)
    }
  }

  const doRescan = async () => {
    try {
      // 重新扫描插件目录（含 tools/models 候选）；状态更新由后端 plugin://status 事件推给 App
      await rescanPlugins()
    } catch (e) {
      console.error(e)
    }
    refreshTools()
    // 插件模型目录清单：仅（首次/手动）扫描时填充；该候选列表当前挂在 disabled input 上，影响极小
    const out: Record<string, string[]> = {}
    for (const p of config.providers) {
      if (isPluginProvider(p.id)) {
        try {
          out[p.id] = await listPluginModels(p.id)
        } catch {
          out[p.id] = []
        }
      }
    }
    setPluginModels(out)
  }

  // Agent 配置（旧配置缺字段时兜底，避免 patch 丢字段）
  const agentCfg: AgentConfig = draft.agent ?? {
    enabled: true,
    tool_choice: 'auto',
    max_rounds: 6,
    // 跨会话读取属隐私敏感能力，默认不给，用户显式开启后才下发检索工具
    memory: false,
  }
  const patchAgent = (p: Partial<AgentConfig>) => patch({ agent: { ...agentCfg, ...p } })

  // 单个工具启用/停用：写进 disabled_tools（内置与插件通用）
  const toggleTool = (name: string, disabled: boolean) => {
    const cur = draft.disabled_tools ?? []
    patch({
      disabled_tools: disabled ? [...new Set([...cur, name])] : cur.filter((n) => n !== name),
    })
    // 本地同步：autosave 有防抖，等它落盘再回查会有明显延迟
    setTools((prev) => prev.map((t) => (t.name === name ? { ...t, disabled } : t)))
  }

  // 工具的运行参数（超时 / 重试）：当前展开编辑的工具 key + 编辑中的草稿值
  const [toolEditing, setToolEditing] = useState<string | null>(null)
  const [toolDraft, setToolDraft] = useState<Record<string, Record<string, unknown>>>({})

  // 展开 / 收起某个工具的参数面板；面板已展开时再点一次即保存。
  // 与「服务配置 / 公网图床」同一套卡片操作：按钮在标题行，编辑区内联展开。
  const toggleToolEdit = async (t: ToolInfo) => {
    if (toolEditing === t.key) {
      // 空值不落盘：留空即沿用内置默认，不能把 "" 当成有效值存进去
      const clean: Record<string, unknown> = {}
      for (const [k, v] of Object.entries(toolDraft[t.key] ?? t.config)) {
        if (v === '' || v === undefined || v === null) continue
        clean[k] = v
      }
      try {
        await setToolConfig(t.key, clean)
        setTools((prev) => prev.map((x) => (x.key === t.key ? { ...x, config: clean } : x)))
        // 后端已落盘，但 draft 里还是旧值；不同步的话下一次 autosave 会用旧 tool_cfg 覆盖掉
        setDraft((d) => ({ ...d, tool_cfg: { ...(d.tool_cfg ?? {}), [t.key]: clean } }))
        setToolEditing(null)
        notify(`已保存「${t.name}」的运行参数`)
      } catch (e) {
        notifyError(e, '保存工具参数失败')
      }
      return
    }
    setToolEditing(t.key)
    setToolDraft((d) => ({ ...d, [t.key]: { ...t.config } }))
  }

  // 按 UiField 渲染一个运行参数字段。核心兜底字段与插件自己声明的字段走同一条路。
  const renderToolField = (t: ToolInfo, f: UiField) => {
    const cur = toolDraft[t.key]?.[f.key] ?? t.config[f.key]
    const setV = (x: unknown) =>
      setToolDraft((d) => ({ ...d, [t.key]: { ...(d[t.key] ?? t.config), [f.key]: x } }))
    if (f.type === 'bool') {
      return (
        <label className="checkline" style={{ marginTop: 6 }} key={f.key}>
          <input type="checkbox" checked={!!cur} onChange={(e) => setV(e.target.checked)} />
          {f.label}
        </label>
      )
    }
    const isNum = f.type === 'number'
    return (
      <Field key={f.key} label={f.label} hint={f.hint}>
        <input
          type={isNum ? 'number' : 'text'}
          placeholder={f.placeholder}
          value={cur === undefined || cur === null ? '' : String(cur)}
          onChange={(e) =>
            setV(isNum ? (e.target.value === '' ? '' : Number(e.target.value)) : e.target.value)
          }
        />
      </Field>
    )
  }

  const patch = (p: Partial<AppConfig>) => setDraft((d) => ({ ...d, ...p }))

  // 新增图床：生成唯一 id；首图床自动设为"当前使用"
  const newHost = (): ImageHostConfig => ({
    id: `host-${Date.now()}`,
    name: '',
    endpoint: '',
    api_key: '',
    file_field: '',
    url_path: '',
    auth_header: '',
    expiration: 0,
  })

  const upsertHost = (h: ImageHostConfig) => {
    setDraft((d) => {
      const exists = d.image_hosts.some((x) => x.id === h.id)
      const hosts = exists
        ? d.image_hosts.map((x) => (x.id === h.id ? h : x))
        : [...d.image_hosts, h]
      // 图床已不是全局开关：视频模式在"未设置"时会自动使用首个可用图床，
      // 因此新增图床无需改动任何模式的参数（已无全局图床开关，用哪个由各模式参数决定）。
      return { ...d, image_hosts: hosts }
    })
    setHostEditing(null)
  }

  const removeHost = (id: string) => {
    // 正在编辑的就是它：一起收起，否则会因为它不在列表里被当成"新增"重新渲染出来
    if (hostEditing?.id === id) setHostEditing(null)
    setDraft((d) => {
      const hosts = d.image_hosts.filter((x) => x.id !== id)
      // 某个模式若指定了这个图床，清成"未设置"，让它回落该模式的默认策略
      const clear = (p?: { image_host: string | null }) => ({
        image_host: p?.image_host === id ? null : (p?.image_host ?? null),
      })
      return {
        ...d,
        image_hosts: hosts,
        params_chat: clear(d.params_chat),
        params_image: clear(d.params_image),
        params_video: clear(d.params_video),
      }
    })
  }

  // 卡片上的「编辑/保存」单按钮：编辑态点保存 → upsert 落盘；非编辑态点编辑 → 进入编辑
  const toggleHostEdit = (h: ImageHostConfig) => {
    if (hostEditing?.id === h.id) {
      upsertHost(hostEditing)
    } else {
      setHostEditing({ ...h })
    }
  }

  const upsertProvider = (p: ProviderConfig) => {
    setDraft((d) => {
      const exists = d.providers.some((x) => x.id === p.id)
      return {
        ...d,
        providers: exists ? d.providers.map((x) => (x.id === p.id ? p : x)) : [...d.providers, p],
      }
    })
    setEditing(null)
  }

  // 删除服务：同时清掉能力分配里引用它的模型槽。否则槽位会指向一个已被删除的服务
  // （实际调用会报"找不到对应的服务配置"），下拉里也选不到，成为悬空配置。
  const removeProvider = (id: string) => {
    // 正在编辑的就是它：一起收起表单，否则会因为"列表里没有它"被当成新增服务重新渲染出来
    if (editing?.id === id) setEditing(null)
    setDraft((d) => {
      const strip = (cap: Capability): Capability => {
        const slots = cap.slots.filter((s) => s.provider_id !== id)
        if (slots.length === cap.slots.length) return cap
        // 删掉当前生效槽后要把 active 收回到合法范围
        return { slots, active: slots.length ? Math.min(cap.active, slots.length - 1) : 0 }
      }
      return {
        ...d,
        providers: d.providers.filter((x) => x.id !== id),
        chat: strip(d.chat),
        vision: strip(d.vision),
        image: strip(d.image),
        video: strip(d.video),
        embedding: strip(d.embedding),
      }
    })
  }

  const testProvider = async (p: ProviderConfig) => {
    setTesting(p.id)
    setTestErr((e) => ({ ...e, [p.id]: '' }))
    try {
      const list = await listModels(p.base_url, p.api_key)
      setModels((m) => ({ ...m, [p.id]: list }))
    } catch (e) {
      setTestErr((err) => ({ ...err, [p.id]: String(e) }))
    } finally {
      setTesting(null)
    }
  }

  // 点模型＝加入该能力的候选列表并设为当前；已存在则直接切到它
  // 点击模型名填入：① 加进目标能力槽并设为当前生效；② 同时给该服务补上对应能力。
  // 只填槽不补能力的话，能力分配里有了这个模型，但服务的能力列表里没有这项，
  // 其它按能力筛选服务的地方（如能力分配里选服务、插件/服务可用性判断）就会漏掉它。
  // 例：往「绘画」填入某服务的模型 → 该服务的 capabilities 自动加上 image。
  const fillSlot = (providerId: string, model: string) => {
    // 服务正在「新增/编辑」、改动还在 editing 里没落进列表时，两边都要照顾到：
    // - 只改 editing → 能力槽会指向一个列表里不存在的服务（能力分配里选不到，分配不完整）；
    // - 只改列表 → 随后点「保存」会用 editing 整条覆盖回去，刚补的能力又丢了。
    // 所以：editing 与列表条目同步补能力；新增（列表里还没有）的服务则带着能力直接落进列表。
    if (editing && editing.id === providerId && !isPluginProvider(providerId)) {
      const addCap = (p: ProviderConfig): ProviderConfig =>
        p.capabilities.includes(fillTarget)
          ? p
          : { ...p, capabilities: [...p.capabilities, fillTarget] }
      const withCap = addCap(editing)
      setEditing(withCap)
      setDraft((d) => ({
        ...d,
        providers: d.providers.some((x) => x.id === providerId)
          ? d.providers.map((x) => (x.id === providerId ? addCap(x) : x))
          : [...d.providers, withCap],
      }))
    }

    setDraft((d) => {
      const cap: Capability = d[fillTarget] ?? { slots: [], active: 0 }
      const idx = cap.slots.findIndex((s) => s.provider_id === providerId && s.model === model)
      const nextCap: Capability =
        idx >= 0
          ? { ...cap, active: idx }
          : {
              slots: [...cap.slots, { provider_id: providerId, model }],
              active: cap.slots.length,
            }
      // 插件服务的能力完全由插件清单 provides 声明、且不写进主配置，核心不代改，跳过
      const providers = isPluginProvider(providerId)
        ? d.providers
        : d.providers.map((p) =>
            p.id === providerId && !p.capabilities.includes(fillTarget)
              ? { ...p, capabilities: [...p.capabilities, fillTarget] }
              : p,
          )
      return { ...d, [fillTarget]: nextCap, providers } as AppConfig
    })
  }

  const visibleModels = (list: string[]) =>
    modelFilter.trim()
      ? list.filter((m) => m.toLowerCase().includes(modelFilter.trim().toLowerCase()))
      : list

  // 任何配置调整即时落盘：草稿一变就防抖写盘并通知父组件，
  // 不再依赖底部“保存设置”按钮。首次渲染（草稿==初始配置）不写。
  const firstRun = useRef(true)
  useEffect(() => {
    if (firstRun.current) {
      firstRun.current = false
      return
    }
    const id = setTimeout(() => {
      saveConfig(draft)
        .then(() =>
          onSaved({
            ...draft,
            workspaces: configRef.current.workspaces,
            active_workspace: configRef.current.active_workspace,
        })
        )
        .catch((e) => notifyError(e, '保存配置失败'))
    }, 300)
    return () => clearTimeout(id)
  }, [draft])

  // 捕获快捷键：进入 recording 后监听下一次按键组合，直接拼成 Tauri 可解析的
  // “修饰键+主键”格式（主键用 KeyboardEvent.code，如 KeyA/Digit1/F1/Space/ArrowUp）。
  useEffect(() => {
    if (!recording && !recordingAction) return
    const onKey = (e: KeyboardEvent) => {
      e.preventDefault()
      const finish = () => {
        setRecording(false)
        setRecordingAction(null)
      }
      if (e.key === 'Escape') {
        finish()
        return
      }
      const mods: string[] = []
      if (e.ctrlKey) mods.push('Ctrl')
      if (e.altKey) mods.push('Alt')
      if (e.shiftKey) mods.push('Shift')
      if (e.metaKey) mods.push('Super')
      // 纯修饰键不结束捕获，等主键
      if (/^(Control|Alt|Shift|Meta|OS)(Left|Right)?$/.test(e.code)) return
      const combo = [...mods, e.code].join('+')
      if (recordingAction) {
        // 应用内快捷键：冲突守卫（与唤起热键 / 其它动作重复 → 提示并放弃）
        if (combo === draft.hotkey) {
          notify('与唤起快捷键冲突，未保存')
          finish()
          return
        }
        const dup = Object.entries({ ...SHORTCUT_DEFAULTS, ...(draft.shortcuts ?? {}) }).find(
          ([id, c]) => id !== recordingAction && c === combo,
        )
        if (dup) {
          notify(`与「${SHORTCUT_LABELS[dup[0]] ?? dup[0]}」的快捷键冲突，未保存`)
          finish()
          return
        }
        patch({ shortcuts: { ...(draft.shortcuts ?? {}), [recordingAction]: combo } })
        finish()
        return
      }
      patch({ hotkey: combo })
      setRecording(false)
    }
    window.addEventListener('keydown', onKey, true)
    return () => window.removeEventListener('keydown', onKey, true)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [recording, recordingAction, draft])

  // 每个能力可配置多个模型候选，用单选按钮指定当前生效的那个
  const slotEditor = (
    label: string,
    key: CapKey,
    caps: string[],
    withEndpoint = false,
  ) => {
    const cap: Capability = draft[key] ?? { slots: [], active: 0 }
    const usable = draft.providers.filter((p) => p.capabilities.some((c) => caps.includes(c)))
    const setCap = (c: Capability) => patch({ [key]: c } as Partial<AppConfig>)

    const update = (i: number, s: SlotRef) =>
      setCap({ ...cap, slots: cap.slots.map((x, k) => (k === i ? s : x)) })

    const addSlot = () =>
      setCap({
        ...cap,
        slots: [...cap.slots, { provider_id: usable[0]?.id ?? '', model: '' }],
        active: cap.slots.length,
      })

    const removeSlot = (i: number) => {
      const slots = cap.slots.filter((_, k) => k !== i)
      setCap({ ...cap, slots, active: Math.min(cap.active, Math.max(0, slots.length - 1)) })
    }

    return (
      <div className="slot-block">
        <div className="slot-row">
          <label>{label}</label>
          <span className="hint">
            {cap.slots.length ? `${cap.slots.length} 个模型` : '未配置'}
          </span>
          <button className="btn icon" title="添加一个模型" onClick={addSlot}>
            +
          </button>
        </div>

        {cap.slots.length === 0 && (
          <div className="hint">
            点「+」添加，或在上方「测试并拉取模型」后点击模型名直接填入
          </div>
        )}

        {cap.slots.map((s, i) => {
          const modelList = s.provider_id ? models[s.provider_id] ?? [] : []
          return (
            <div key={i} className={`slot-item ${i === cap.active ? 'on' : ''}`}>
              <div className="slot-row">
                <input
                  type="radio"
                  name={`cap_${key}`}
                  checked={i === cap.active}
                  title="设为当前使用"
                  onChange={() => setCap({ ...cap, active: i })}
                />
                <select
                  value={s.provider_id}
                  onChange={(e) => update(i, { ...s, provider_id: e.target.value })}
                >
                  <option value="">未设置</option>
                  {usable.map((p) => (
                    <option key={p.id} value={p.id}>
                      {p.name || p.base_url}
                    </option>
                  ))}
                </select>
                {isPluginProvider(s.provider_id) ? (
                  <>
                    <input
                      placeholder="到插件配置里选模型"
                      list={`plug_models_${i}`}
                      value={modelName(s.model)}
                      disabled
                      onChange={(e) => update(i, { ...s, model: e.target.value })}
                      title={s.model || '模型在插件配置里指定，切换需重启'}
                    />
                    <datalist id={`plug_models_${i}`}>
                      {(pluginModels[s.provider_id] ?? []).map((m) => (
                        <option key={m} value={m} />
                      ))}
                    </datalist>
                  </>
                ) : (
                  <>
                    <input
                      placeholder="模型名"
                      list={`models_${key}_${i}`}
                      value={s.model}
                      onChange={(e) => update(i, { ...s, model: e.target.value })}
                    />
                    <datalist id={`models_${key}_${i}`}>
                      {modelList.map((m) => (
                        <option key={m} value={m} />
                      ))}
                    </datalist>
                  </>
                )}
                <button
                  className="btn danger icon"
                  title="删除这个模型"
                  onClick={() => removeSlot(i)}
                >
                  <IconX />
                </button>
              </div>

              {withEndpoint && (
                <>
                  <div className="slot-row sub">
                    <label>接口路径</label>
                    <input
                      placeholder="留空则自动尝试，例如 /videos"
                      value={s.endpoint ?? ''}
                      onChange={(e) =>
                        update(i, { ...s, endpoint: e.target.value || undefined })
                      }
                    />
                  </div>
                  <div className="slot-row sub">
                    <label>附加参数</label>
                    <input
                      placeholder='JSON，例如 {"mode":"ti2vid"}'
                      value={s.params ?? ''}
                      onChange={(e) => update(i, { ...s, params: e.target.value || undefined })}
                    />
                  </div>
                </>
              )}
            </div>
          )
        })}
      </div>
    )
  }

  // 统一的 provider 卡片：插件按 config_ui 生成内联编辑，非插件（API 服务）走通用字段。
  // 保存统一由卡片上的「编辑/保存」单按钮负责；仅 isNew（新增流程）额外给「取消」用于丢弃。
  const renderProviderCard = (p: ProviderConfig, isNew = false) => {
    const e = editing
    const set = (np: Partial<ProviderConfig>) =>
      setEditing({ ...(editing as ProviderConfig), ...np })
    const toggleCap = (c: string) => {
      const cur = editing as ProviderConfig
      const has = cur.capabilities.includes(c as CapKey)
      set({
        capabilities: has
          ? cur.capabilities.filter((x) => x !== c)
          : [...cur.capabilities, c as CapKey],
      })
    }
    const showFields = !!e && e.id === p.id && !isPluginProvider(p.id)
    return (
      <div className="provider-wrap" key={isNew ? `new-${p.id}` : p.id}>
        <div className="provider-card">
          <div className="row">
            <div>
              <div className="name">{p.name || (isNew ? '(新服务)' : '(未命名)')}</div>
              <div className="url">{p.base_url}</div>
            </div>
            <div className="btn-row">
              <button
                className="btn"
                hidden={isPluginProvider(p.id)}
                onClick={() => testProvider(p)}
              >
                测试并拉取模型
              </button>
              {isPluginProvider(p.id) ? (
                <>
                  {/* 启停合并成一个按钮：运行中显示“停止”，未运行显示“启动” */}
                  <button
                    className={`btn ${pluginActive(p.id) ? '' : 'primary'}`}
                    disabled={starting === p.id}
                    onClick={() => (pluginActive(p.id) ? doStop(p.id) : doStart(p.id))}
                  >
                    {starting === p.id ? '处理中…' : pluginActive(p.id) ? '停止' : '启动'}
                  </button>
                  <button
                    className={`btn ${editing?.id === p.id ? 'primary' : ''}`}
                    onClick={() => toggleEdit(p)}
                  >
                    {editing?.id === p.id ? '保存' : '编辑'}
                  </button>
                  <button
                    className="btn"
                    title="用系统默认程序打开 sidecar.log（独立窗口）"
                    onClick={() => onOpenLog(p.id)}
                  >
                    日志
                  </button>
                </>
              ) : (
                <>
                  <button
                    className={`btn ${editing?.id === p.id ? 'primary' : ''}`}
                    onClick={() => toggleEdit(p)}
                  >
                    {editing?.id === p.id ? '保存' : '编辑'}
                  </button>
                  {isNew ? (
                    <button className="btn" onClick={() => setEditing(null)}>
                      取消
                    </button>
                  ) : (
                    <button className="btn danger" onClick={() => removeProvider(p.id)}>
                      删除
                    </button>
                  )}
                </>
              )}
            </div>
          </div>

          {isPluginProvider(p.id) && (
            <div className="url">
              <span className={`plug-status ${pluginState(p.id)}`}>
                {pluginState(p.id) === 'ok'
                  ? '已就绪'
                  : pluginState(p.id) === 'busy'
                    ? '启动中…'
                    : '未启动'}
              </span>
              {statusOf(p.id)?.command
                ? ` · ${statusOf(p.id)?.command}`
                : ' · 未指定启动文件'}
            </div>
          )}
          {isPluginProvider(p.id) && startErr[p.id] && (
            <div className="err">{startErr[p.id]}</div>
          )}

          {models[p.id] && (
            <div className="model-list">
              <div className="model-target">
                <span className="hint">共 {models[p.id].length} 个，点击填入：</span>
                <select
                  value={fillTarget}
                  onChange={(ev) => setFillTarget(ev.target.value as SlotTarget)}
                >
                  {SLOT_TARGETS.map((k) => (
                    <option key={k} value={k}>
                      {CAP_LABEL[k]}
                    </option>
                  ))}
                </select>
              </div>
              <input
                className="model-filter"
                placeholder="过滤模型名…"
                value={modelFilter}
                onChange={(ev) => setModelFilter(ev.target.value)}
              />
              <div className="model-chips">
                {visibleModels(models[p.id]).map((m) => (
                  <button
                    key={m}
                    className="chip"
                    title={`填入「${CAP_LABEL[fillTarget]}」`}
                    onClick={() => fillSlot(p.id, m)}
                  >
                    {m}
                  </button>
                ))}
              </div>
            </div>
          )}
          {testErr[p.id] && <div className="err">{testErr[p.id]}</div>}

          <div className="caps">
            {p.capabilities.map((c) => (
              <span key={c} className="cap">
                {c}
              </span>
            ))}
          </div>
        </div>

        {/* 插件：按 config_ui 生成内联编辑面板 */}
        {editing?.id === p.id && isPluginProvider(p.id) && (
          <div className="provider-card editing">
            {statusOf(p.id)?.config_ui?.map((f) =>
              f.type === 'bool' ? (
                <label className="checkline" style={{ marginTop: 6 }} key={f.key}>
                  <input
                    type="checkbox"
                    checked={!!pluginCfg(p.id)[f.key]}
                    onChange={(ev) => setPluginCfg(p.id, f.key, ev.target.checked)}
                  />
                  {f.label}
                </label>
              ) : f.type === 'file' ? (
                <div className="field" style={{ marginTop: 6 }} key={f.key}>
                  <label>{f.label}</label>
                  <div className="slot-row">
                    <input
                      placeholder="未选择"
                      value={(pluginCfg(p.id)[f.key] as string) ?? ''}
                      readOnly
                    />
                    <button className="btn" onClick={() => pickFile(p.id, f.key)}>
                      选择文件…
                    </button>
                    {(pluginCfg(p.id)[f.key] as string) && (
                      <button
                        className="btn"
                        onClick={() => setPluginCfg(p.id, f.key, '')}
                      >
                        清除
                      </button>
                    )}
                  </div>
                  {f.hint && <div className="hint">{f.hint}</div>}
                </div>
              ) : f.type === 'lines' ? (
                <Field key={f.key} label={f.label} hint={f.hint}>
                  <textarea
                    rows={4}
                    placeholder={f.placeholder}
                    value={((pluginCfg(p.id)[f.key] as string[]) ?? []).join('\n')}
                    onChange={(ev) =>
                      setPluginCfg(
                        p.id,
                        f.key,
                        ev.target.value
                          .split('\n')
                          .map((x) => x.trim())
                          .filter(Boolean),
                      )
                    }
                  />
                </Field>
              ) : f.type === 'select' ? (
                <Field key={f.key} label={f.label} hint={f.hint}>
                  <select
                    value={(pluginCfg(p.id)[f.key] as string) ?? ''}
                    onChange={(ev) => setPluginCfg(p.id, f.key, ev.target.value)}
                  >
                    {(() => {
                      // 当前值不在选项里（旧配置/自定义值）时补进去，避免显示丢值
                      const cur = (pluginCfg(p.id)[f.key] as string) ?? ''
                      const opts = f.options ?? []
                      const list = cur && !opts.includes(cur) ? [cur, ...opts] : opts
                      return list.map((o) => (
                        <option key={o} value={o}>
                          {o}
                        </option>
                      ))
                    })()}
                  </select>
                </Field>
              ) : f.type === 'number' ? (
                <Field key={f.key} label={f.label} hint={f.hint}>
                  <input
                    placeholder={f.placeholder}
                    value={(pluginCfg(p.id)[f.key] as number) ?? ''}
                    onChange={(ev) => {
                      const t = ev.target.value.trim()
                      const n = t ? Number(t) : undefined
                      setPluginCfg(p.id, f.key, n && !Number.isNaN(n) ? n : undefined)
                    }}
                  />
                </Field>
              ) : (
                <Field key={f.key} label={f.label} hint={f.hint}>
                  <input
                    placeholder={f.placeholder}
                    value={(pluginCfg(p.id)[f.key] as string) ?? ''}
                    onChange={(ev) => setPluginCfg(p.id, f.key, ev.target.value)}
                  />
                </Field>
              ),
            )}

            <div className="hint" style={{ marginTop: 6 }}>
              插件配置随插件文件保存，升级或替换插件时注意备份。
            </div>
          </div>
        )}

        {/* 非插件（API 服务）：直接绑定 editing 的字段，保存由卡片「保存」按钮统一处理 */}
        {showFields && (
          <div className="provider-card editing">
            <Field label="名称" marginTop={0}>
              <input
                value={editing?.name ?? ''}
                placeholder="例如 OpenAI"
                onChange={(ev) => set({ name: ev.target.value })}
              />
            </Field>
            <Field label="接口地址（base_url）">
              <input
                value={editing?.base_url ?? ''}
                placeholder="https://api.openai.com/v1"
                onChange={(ev) => set({ base_url: ev.target.value })}
              />
            </Field>
            <Field label="API Key">
              <input
                value={editing?.api_key ?? ''}
                placeholder="sk-..."
                onChange={(ev) => set({ api_key: ev.target.value })}
              />
            </Field>
            {/* 「能力」是多选且带核心语义（联动五个能力槽），不适合声明式化，
                只套 Field 的外壳，内容保持手写 */}
            <Field label="能力">
              <div className="caps">
                {ALL_CAPS.map((c) => (
                  <label key={c} className="checkline">
                    <input
                      type="checkbox"
                      checked={editing?.capabilities.includes(c as CapKey) ?? false}
                      onChange={() => toggleCap(c)}
                    />
                    {c}
                  </label>
                ))}
              </div>
            </Field>
          </div>
        )}
      </div>
    )
  }

  // 只渲染当前分类的区块；**不传 group**（整屏设置页）就全渲染
  const inGroup = (g: RightGroupId) => !group || group === g

  // 图床卡片：与服务配置一致，只提供服务（增删改）；"当前使用"在对话输入框切换
  return (
    <div className="settings">
      {inGroup('service') && (
        <>
          <div className="section">
            <h2>服务配置</h2>
            <div className="btn-row" style={{ marginBottom: 8 }}>
              <button
                className="btn"
                title="重新扫描 plugins 目录，不用重启 app"
                onClick={doRescan}
              >
                重新扫描插件
              </button>
            </div>
            {draft.providers.length === 0 && (
              <div className="hint" style={{ marginBottom: 8 }}>
                还没有服务，点下面「新增」添加一个（支持任何 OpenAI 兼容接口）
              </div>
            )}
            {draft.providers.map((p) => renderProviderCard(p, false))}

            {/* 新增的服务（还没写入列表）单独渲染成一张卡片，复用「编辑/保存」单按钮 */}
            {editing &&
              !isPluginProvider(editing.id) &&
              !draft.providers.some((p) => p.id === editing.id) &&
              renderProviderCard(editing, true)}

            {!editing && (
              <button className="btn" onClick={() => setEditing(emptyProvider())}>
                + 新增服务
              </button>
            )}
          </div>

          <div className="section">
            <h2>能力分配</h2>
            {slotEditor('对话', 'chat', ['chat'])}
            {slotEditor('视觉', 'vision', ['vision', 'chat'])}
            {slotEditor('绘画', 'image', ['image'])}
            {slotEditor('视频', 'video', ['video'])}
            {slotEditor('向量', 'embedding', ['embedding'])}
            <div className="hint">
              语义检索（知识库）专用，对话 / 绘画 / 视频用不到，无需配置。
            </div>
          </div>

          <HostsSection
            hosts={draft.image_hosts}
            hostEditing={hostEditing}
            setHostEditing={setHostEditing}
            newHost={newHost}
            toggleHostEdit={toggleHostEdit}
            removeHost={removeHost}
          />
        </>
      )}

      {inGroup('tools') && (
        <ToolsSection
          tools={tools}
          agentCfg={agentCfg}
          patchAgent={patchAgent}
          toggleTool={toggleTool}
          toggleToolEdit={toggleToolEdit}
          toolEditing={toolEditing}
          renderToolField={renderToolField}
          doRescan={doRescan}
        />
      )}

      {inGroup('general') && (
        <>
          <HotkeySection
            hotkey={draft.hotkey}
            recording={recording}
            setRecording={setRecording}
            onClear={() => patch({ hotkey: '' })}
            shortcuts={draft.shortcuts}
            recordingAction={recordingAction}
            onStartRecordAction={(id) => {
              setRecording(false)
              setRecordingAction(id)
            }}
            onResetAction={(id) =>
              patch({
                shortcuts: Object.fromEntries(
                  Object.entries(draft.shortcuts ?? {}).filter(([k]) => k !== id),
                ),
              })
            }
            onResetAll={() => patch({ shortcuts: {} })}
          />

          <StorageSection
            dataDirPath={dataDirPath}
            portable={portable}
            dataDir={draft.data_dir}
            onPickDataDir={pickDataDir}
            onResetDataDir={resetDataDir}
            onExport={exportAll}
            onBackup={backupAll}
          />

          <VoiceSection />

          <div className="field">
            <label>工作空间主动索引（注入系统提示）</label>
            <label className="checkline" style={{ marginTop: 6 }}>
              <input
                type="checkbox"
                checked={!!draft.workspace_index?.enabled}
                onChange={(e) =>
                  patch({
                    workspace_index: {
                      enabled: e.target.checked,
                      max_entries: draft.workspace_index?.max_entries ?? 400,
                      max_depth: draft.workspace_index?.max_depth ?? 6,
                    },
                  })
                }
              />
              启用：每次对话把当前工作空间的有界文件树快照注入系统提示
            </label>
            <div className="hint">
              开启后模型回答前就能看到工作空间的目录结构，找文件更快。
              规模上限与常见大目录的跳过均已自动处理。
            </div>
          </div>

          <BehaviorSection
            autoHideOnBlur={!!draft.auto_hide_on_blur}
            onChange={(v) => patch({ auto_hide_on_blur: v })}
          />
        </>
      )}

      <div className="hint autosaverow">改动即时保存，无需手动保存</div>
    </div>
  )
}

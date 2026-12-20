import { useEffect, useState } from 'react'
import {
  deleteConversation,
  newPromptTemplate,
  newSkill,
  importSkillFiles,
  setDialogOpen,
  updateConversation,
  type Conversation,
  type PromptTemplate,
  type Skill,
} from '../lib/api'
// 注意：本组件已有 `open` 属性（侧边栏展开状态），故对话框的 open 起别名避免撞名
import { open as openFileDialog } from '@tauri-apps/plugin-dialog'
import { IconCheck, IconChevronDown, IconChevronRight, IconEdit, IconX } from './icons'
import { onChildState, cleanupChildSessions } from '../lib/api'
import { notify, notifyError } from '../lib/notify'
import { useInlineEdit } from '../lib/useInlineEdit'

export default function ConversationPanel({
  conversations,
  currentId,
  open,
  onSelect,
  onChange,
  onNewConversation,
  systemPrompts,
  onPromptChange,
  skills,
  onSkillChange,
  onSkillTrigger,
  tab,
  /** 把"当前 tab 的新建动作"交给调用方（外壳要用它渲染导航末尾的「＋」） */
  onRegisterNew,
}: {
  conversations: Conversation[]
  currentId: string
  open?: boolean
  onSelect: (id: string) => void
  onChange: () => void
  onNewConversation: () => void
  systemPrompts: PromptTemplate[]
  onPromptChange: (next: PromptTemplate[]) => void
  skills: Skill[]
  onSkillChange: (next: Skill[]) => void
  /** 点击技能：把 `/trigger ` 交给输入框 */
  onSkillTrigger: (s: Skill) => void
  tab: 'conv' | 'prompt' | 'skill'
  onRegisterNew?: (fn: () => void) => void
}) {
  // ---- 对话编辑（标题 + 系统提示词快照） ----
  const [editingId, setEditingId] = useState<string | null>(null)
  const [editPrompt, setEditPrompt] = useState('')
  const [editTitle, setEditTitle] = useState('')

  // ---- 提示词模板编辑：走通用行内编辑状态机 ----
  // 未改动就点「保存」→ 不触发 onSave、不产生任何写入（等效取消）；改动过才保存。
  const promptEdit = useInlineEdit<PromptTemplate>({
    isEqual: (a, b) => a.name === b.name && a.content === b.content,
    onSave: (item) => {
      onPromptChange(
        systemPrompts.map((p) =>
          p.id === item.id ? { ...item, name: item.name || '未命名', updated_at: Date.now() } : p,
        ),
      )
    },
  })

  const currentConv = conversations.find((c) => c.id === currentId) ?? null

  // ---------- 对话 ----------
  const remove = async (id: string) => {
    await deleteConversation(id)
    await onChange()
  }

  const saveEdit = async (id: string) => {
    await updateConversation(id, editTitle || undefined, editPrompt)
    setEditingId(null)
    await onChange()
  }

  // 编辑按钮自切换：第一次点展开，再点一次就是保存。
  // 若切换到另一条正在编辑的会话，先保存上一条，避免改动丢失。
  const toggleEdit = async (c: Conversation) => {
    if (editingId === c.id) {
      await saveEdit(c.id)
      return
    }
    if (editingId) {
      await updateConversation(editingId, editTitle || undefined, editPrompt)
      await onChange()
    }
    setEditingId(c.id)
    setEditPrompt(c.system_prompt)
    setEditTitle(c.title)
  }

  // ---------- 提示词模板 ----------
  const addPrompt = () => {
    const t = newPromptTemplate()
    onPromptChange([...systemPrompts, t])
    promptEdit.startEdit(t)
  }

  // ---- 技能：与提示词共用同一套行内编辑（未改动点保存 = 不写入，等效取消）----
  const skillEdit = useInlineEdit<Skill>({
    isEqual: (a, b) =>
      a.trigger === b.trigger &&
      a.name === b.name &&
      a.desc === b.desc &&
      a.content === b.content &&
      a.mode === b.mode,
    onSave: (item) => {
      setAddingId(null)
      onSkillChange(
        skills.map((s) => (s.id === item.id ? { ...item, updated_at: Date.now() } : s)),
      )
    },
  })

  // 正在"新增中"的空白技能 id（点「＋」产生）。只有这张卡才显示导入入口；
  // 用导入创建技能时要先把它丢掉，避免留下一条空技能。
  const [addingId, setAddingId] = useState<string | null>(null)

  const addSkill = () => {
    const s = newSkill()
    onSkillChange([...skills, s])
    skillEdit.startEdit(s)
    setAddingId(s.id)
  }

  const deleteSkill = (s: Skill) => {
    if (!window.confirm(`删除技能「${s.name}」？`)) return
    if (addingId === s.id) setAddingId(null)
    onSkillChange(skills.filter((x) => x.id !== s.id))
  }

  /** 导入市面主流技能包：选文件/文件夹 → 后端解析 → 与现有技能按触发名去重后合并 */
  const importSkill = async (kind: 'file' | 'dir') => {
    // 原生对话框会让主窗口失焦，先抑制"失焦自动隐藏"
    setDialogOpen(true).catch(() => {})
    try {
      // 技能包既可能是单文件（SKILL.md / .mdc / .json），也可能是整个文件夹（含 SKILL.md），
      // 对话框一次只能选一种，所以分两个入口。
      const picked =
        kind === 'dir'
          ? await openFileDialog({ multiple: false, directory: true })
          : await openFileDialog({
              multiple: true,
              directory: false,
              filters: [{ name: '技能包', extensions: ['zip', 'md', 'mdc', 'txt', 'json'] }],
            })
      const paths = Array.isArray(picked) ? picked : picked ? [picked] : []
      if (paths.length === 0) return
      const parsed = await importSkillFiles(paths)
      // 导入是"直接创建"：先把"新建中"的空白卡丢掉再写入结果，避免多出一条空技能
      const base = addingId ? skills.filter((s) => s.id !== addingId) : skills
      const taken = new Set(base.map((s) => s.trigger))
      const next = [...base]
      for (const s of parsed) {
        let trigger = s.trigger
        let n = 1
        while (taken.has(trigger)) {
          n += 1
          trigger = `${s.trigger}-${n}`
        }
        taken.add(trigger)
        next.push({ ...s, trigger })
      }
      onSkillChange(next)
      setAddingId(null)
      skillEdit.cancel()
      notify(`已导入 ${parsed.length} 个技能`)
    } catch (e) {
      notifyError(e, '导入技能失败')
    } finally {
      setDialogOpen(false).catch(() => {})
    }
  }

  /** 点击技能：把 `/trigger ` 交给输入框，让用户接着输入内容（不直接发送） */
  const applySkill = (s: Skill) => {
    if (!s.trigger.trim()) {
      notify('这个技能还没填触发名，先在「/xxx」那一栏填个名字')
      return
    }
    onSkillTrigger(s)
  }

  const deletePrompt = (t: PromptTemplate) => {
    if (!window.confirm(`删除提示词「${t.name}」？已加载到对话的副本不受影响。`)) return
    onPromptChange(systemPrompts.filter((p) => p.id !== t.id))
  }

  // 把模板加载进当前对话：复制 content 到会话 system_prompt 快照（不存引用）。
  const applyPrompt = async (t: PromptTemplate) => {
    if (!currentConv) {
      notify('请先选择一个对话')
      return
    }
    const cur = currentConv.system_prompt
    if (cur && cur !== t.content) {
      if (!window.confirm('将覆盖当前对话的系统提示词，确定？')) return
    }
    try {
      await updateConversation(currentConv.id, undefined, t.content)
      await onChange()
    } catch (e) {
      console.error(e)
      notifyError(e, '应用失败')
    }
  }

  // 侧边栏收起（或常驻关闭）时，若还有编辑态则自动保存并退出编辑，
  // 下次打开就是正常的列表状态。
  useEffect(() => {
    if (open === false && (editingId || promptEdit.editingId)) {
      ;(async () => {
        try {
          if (editingId) {
            await updateConversation(editingId, editTitle || undefined, editPrompt)
          }
          // 未改动不会写入（commit 内部已判断），改动过才保存
          promptEdit.commit()
          setEditingId(null)
          await onChange()
        } catch (e) {
          console.error(e)
        }
      })()
    }
    // 仅在展开状态变化时触发，用当时的编辑值保存
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open])

  // tab 栏已交给外壳（Sidebar）渲染，这里只留内容。
  // 「＋」的**行为**还在这里：新建提示词 / 新建技能都要用到本组件的行内编辑状态机
  // （promptEdit.startEdit / skillEdit.startEdit / addingId），提到 App 就断。
  // 故把"当前 tab 对应的新建动作"注册出去，外壳只负责画这个按钮。
  useEffect(() => {
    onRegisterNew?.(
      tab === 'conv' ? onNewConversation : tab === 'prompt' ? addPrompt : addSkill,
    )
  })

  // P2 子会话委派：主列表只放顶层会话；子会话（parent_id 非空）收进底部折叠区——
  // 它们是模型委派出来的任务记录，混进主列表只会刷屏，但必须可打开检视（可审计）
  const mainConvs = conversations.filter((c) => !c.parent_id)
  const subConvs = conversations.filter((c) => c.parent_id)
  const [showSubs, setShowSubs] = useState(false)
  // 子会话运行状态徽章（P2b §14.4）：child://state 事件驱动，id → running/done/failed
  const [childStates, setChildStates] = useState<Record<string, string>>({})
  useEffect(() => {
    const u = onChildState((e) => {
      setChildStates((prev) => ({ ...prev, [e.conversation_id]: e.state }))
    })
    return () => {
      u.then((f) => f())
    }
  }, [])

  return (
    <div className="conv-panel">
      {tab === 'conv' ? (
        <div className="conv-list">
          {mainConvs.length === 0 && (
            <div className="hint">还没有对话，点上方“新建”创建一个</div>
          )}
          {mainConvs.map((c) => (
            <div
              key={c.id}
              className={`provider-card ${c.id === currentId ? 'active' : ''}`}
            >
              <div className="row">
                <div className="conv-main" onClick={() => onSelect(c.id)}>
                  <div className="name">{c.title}</div>
                  <div className="url">
                    {c.turns.length} 轮对话
                    {c.system_prompt ? ' · 已设提示词' : ''}
                  </div>
                </div>
                <div className="btn-row">
                  <button
                    className={`btn icon ${editingId === c.id ? 'primary' : ''}`}
                    title={editingId === c.id ? '保存修改' : '编辑标题与系统提示词'}
                    onClick={() => toggleEdit(c)}
                  >
                    {editingId === c.id ? <IconCheck /> : <IconEdit />}
                  </button>
                  <button
                    className="btn danger icon"
                    title="删除该对话"
                    onClick={() => remove(c.id)}
                  >
                    <IconX />
                  </button>
                </div>
              </div>

              {editingId === c.id && (
                <div className="field" style={{ marginTop: 8 }}>
                  <label>标题</label>
                  <input
                    value={editTitle}
                    onChange={(e) => setEditTitle(e.target.value)}
                  />
                  <label style={{ marginTop: 6 }}>
                    该对话的系统提示词（独立，不影响其他对话）
                  </label>
                  <textarea
                    rows={3}
                    value={editPrompt}
                    placeholder="你是一个…"
                    onChange={(e) => setEditPrompt(e.target.value)}
                  />
                </div>
              )}
            </div>
          ))}

          {/* 子任务（P2）：模型委派出的子会话，默认折叠；点开可检视完整过程（可审计） */}
          {subConvs.length > 0 && (
            <div className="sub-sessions">
              <button
                className="sub-sessions-toggle"
                onClick={() => setShowSubs((v) => !v)}
                title="模型通过 spawn_session 委派出的子任务，点击展开检视"
              >
                {showSubs ? <IconChevronDown /> : <IconChevronRight />}
                子任务 ({subConvs.length})
                <button
                  className="sub-sessions-clean"
                  title="删除所有已完成的子任务（正在运行的不删）"
                  onClick={async () => {
                    const n = await cleanupChildSessions().catch(() => 0)
                    onChange()
                    if (n > 0) notify(`已清理 ${n} 个子任务`)
                  }}
                >
                  清理已完成
                </button>
              </button>
              {showSubs &&
                subConvs.map((c) => (
                  <div
                    key={c.id}
                    className={`provider-card sub-session ${c.id === currentId ? 'active' : ''}`}
                    onClick={() => onSelect(c.id)}
                    title="点击打开该子任务（只读检视）"
                  >
                    <div className="row">
                      <div className="conv-main">
                        <div className="name">
                          {childStates[c.id] === 'running' ? (
                            <span className="sub-badge running" title="正在执行" />
                          ) : childStates[c.id] === 'failed' ? (
                            <span className="sub-badge failed" title="失败">✗</span>
                          ) : childStates[c.id] === 'stopped' ? (
                            <span className="sub-badge stopped" title="已停止">⏸</span>
                          ) : (
                            <span className="sub-badge done" title="已完成">✓</span>
                          )}
                          ⟐ {c.title}
                        </div>
                        <div className="url">
                          {c.turns.length} 轮 · 委派子任务
                        </div>
                      </div>
                    </div>
                  </div>
                ))}
            </div>
          )}
        </div>
      ) : tab === 'prompt' ? (
        <div className="prompt-list">
          {systemPrompts.length === 0 && (
            <div className="hint">还没有提示词，点上方“新建”创建一个</div>
          )}
          {systemPrompts.map((t) => {
            const active = !!currentConv && currentConv.system_prompt === t.content
            return (
              <div
                key={t.id}
                className={`provider-card ${active ? 'active' : ''}`}
              >
                <div className="row">
                  <div
                    className="conv-main"
                    style={{ cursor: 'pointer' }}
                    title="点击应用到当前对话"
                    onClick={() => applyPrompt(t)}
                  >
                    <div className="name">
                      {t.name}
                      {active && <span className="tag">使用中</span>}
                    </div>
                    <div className="url prompt-preview">{t.content || '（空）'}</div>
                  </div>
                  <div className="btn-row">
                    <button
                      className={`btn icon ${promptEdit.editingId === t.id ? 'primary' : ''}`}
                      title={promptEdit.editingId === t.id ? '保存修改' : '编辑模板'}
                      onClick={() => promptEdit.toggle(t)}
                      >
                      {promptEdit.editingId === t.id ? <IconCheck /> : <IconEdit />}
                      </button>
                      <button
                      className="btn danger icon"
                      title="删除该模板"
                      onClick={() => deletePrompt(t)}
                      >
                      <IconX />
                      </button>
                  </div>
                </div>

                {promptEdit.editingId === t.id && promptEdit.buffer && (
                  <div className="field" style={{ marginTop: 8 }}>
                    <label>名称</label>
                    <input
                      value={promptEdit.buffer.name}
                      onChange={(e) => promptEdit.patch({ name: e.target.value })}
                    />
                    <label style={{ marginTop: 6 }}>提示词内容</label>
                    <textarea
                      rows={4}
                      value={promptEdit.buffer.content}
                      placeholder="你是一个…"
                      onChange={(e) => promptEdit.patch({ content: e.target.value })}
                    />
                  </div>
                )}
              </div>
            )
          })}
        </div>
      ) : (
        <div className="skill-list">
          {skills.length === 0 && (
            <div className="hint">还没有技能，点上方“新建”创建一个，或在新建卡里「导入技能包」</div>
          )}
          {skills.map((s) => (
            <div key={s.id} className="provider-card">
              <div className="row">
                <div
                  className="conv-main"
                  style={{ cursor: 'pointer' }}
                  title="点击在输入框填入 /触发名"
                  onClick={() => applySkill(s)}
                >
                  <div className="name">
                    <span className="tag">/{s.trigger || '未设置'}</span> {s.name}
                  </div>
                  <div className="url prompt-preview">{s.desc || s.content || '（空）'}</div>
                  {!!s.refs?.length && (
                    <div className="url prompt-preview">
                      含 {s.refs.length} 个参考文件 · 约{' '}
                      {Math.round(s.refs.reduce((n, r) => n + r.content.length, 0) / 1024)}KB
                    </div>
                  )}
                </div>
                <div className="btn-row">
                  <button
                    className={`btn icon ${skillEdit.editingId === s.id ? 'primary' : ''}`}
                    title={skillEdit.editingId === s.id ? '保存修改' : '编辑技能'}
                    onClick={() => skillEdit.toggle(s)}
                  >
                    {skillEdit.editingId === s.id ? <IconCheck /> : <IconEdit />}
                  </button>
                  <button
                    className="btn danger icon"
                    title="删除该技能"
                    onClick={() => deleteSkill(s)}
                  >
                    <IconX />
                  </button>
                </div>
              </div>

              {skillEdit.editingId === s.id && skillEdit.buffer && (
                <div className="field" style={{ marginTop: 8 }}>
                  {/* 导入入口只在"新建中"的这张空白卡上出现：选什么就按什么解析，
                      导入成功直接创建技能（立即写入），不会停在这张卡里等再点保存 */}
                  {s.id === addingId && (
                    <div className="btn-row" style={{ padding: '0 0 8px' }}>
                      <span className="hint">导入：</span>
                      <button
                        className="btn"
                        title="导入 zip 技能包，或 SKILL.md / .mdc / .md / .txt / .json 文件"
                        onClick={() => importSkill('file')}
                      >
                        文件
                      </button>
                      <button
                        className="btn"
                        title="导入整个技能包文件夹（自动找里面的 SKILL.md）"
                        onClick={() => importSkill('dir')}
                      >
                        文件夹
                      </button>
                    </div>
                  )}
                  <label>触发名（/xxx）</label>
                  <input
                    value={skillEdit.buffer.trigger}
                    placeholder="translate"
                    onChange={(e) =>
                      skillEdit.patch({ trigger: e.target.value.trim().toLowerCase() })
                    }
                  />
                  <label style={{ marginTop: 6 }}>名称</label>
                  <input
                    value={skillEdit.buffer.name}
                    onChange={(e) => skillEdit.patch({ name: e.target.value })}
                  />
                  <label style={{ marginTop: 6 }}>说明</label>
                  <input
                    value={skillEdit.buffer.desc}
                    placeholder="在 / 菜单里显示的一句话"
                    onChange={(e) => skillEdit.patch({ desc: e.target.value })}
                  />
                  <label style={{ marginTop: 6 }}>技能内容（注入的提示词）</label>
                  <textarea
                    rows={4}
                    value={skillEdit.buffer.content}
                    placeholder="请把下面内容翻译成…"
                    onChange={(e) => skillEdit.patch({ content: e.target.value })}
                  />
                </div>
              )}
            </div>
          ))}
        </div>
      )}
    </div>
  )
}

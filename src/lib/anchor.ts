// 输入框锚点的解析（`/` 命令 与 `@` 引用）。
//
// 从 `ChatView.tsx` 拆出（计划见 `docs/巨石文件拆分计划.md`）。
// 全是**纯函数**：字符串/对象进，字符串/对象出，不碰 React 状态、不发请求。
//
// 这几条规则是全项目最容易"悄悄退化"的（改坏了当时看不出来，过几周才发现），
// 单独成文件正是为了能补测试把行为锁住。
//
// 本轮只做搬运：位置变了，逻辑一行未改。

import type { Skill, Step } from './api'
import type { ChatCommand, RefItem } from './commands'
import { BUILTIN_COMMANDS } from './commands'

// ---- 统一过程步骤：Agent（chat://tool）与手动链路（gen://step）归一到同一结构 ----
// 用 source 显式区分来源，不再靠字段名猜测（旧的 isGenStep），也不再按模式丢弃事件。
export const STEP_ARG_KEYS = [
  'arguments',
  'prompt',
  'size',
  'params',
  'seconds',
  'mode',
  'images',
  'first_frame',
  'last_frame',
  // 上传图床工具（upload_image）专用：所用图床名 / 解析出的公网 URL 摘要
  'host',
  'urls',
  'unknown',
  'repeat',
] as const

export const stepArgs = (raw: Record<string, any>): Record<string, unknown> | null => {
  const a: Record<string, unknown> = {}
  for (const k of STEP_ARG_KEYS) {
    if (raw[k] !== undefined) a[k] = raw[k]
  }
  return Object.keys(a).length ? a : null
}

export const toStep = (raw: Record<string, any>, source: string): Step => ({
  id: `${source}_${raw.name ?? ''}_${raw.phase ?? 'done'}_${Date.now()}_${Math.random()
    .toString(36)
    .slice(2, 7)}`,
  name: raw.name ?? '',
  source,
  phase: raw.phase ?? 'done',
  ms: typeof raw.ms === 'number' ? raw.ms : null,
  args: stepArgs(raw),
  result: raw.result ?? null,
  error: raw.error ?? null,
  // 分轮归属（§13.9 修正）：事件载荷里的 round 必须透传——步骤落库就是这份对象
  round: typeof raw.round === "number" ? raw.round : null,
})

// 把参数/返回 JSON 里的超长 data URL 压成摘要，避免把整段 2MB base64 怼进提示栏，
// 同时让“参考图到底有没有被注入”一眼可见。
export const redactDataUrls = (s: string): string =>
  s.replace(/"data:image\/[a-z]+;base64,[A-Za-z0-9+/=]+"/g, (m) => {
    const kb = Math.round((m.length - 2) / 1024)
    const head = m.slice(1, 1 + 22) // 去掉首尾引号，取 data:image/png;base64,iVBOR
    return `"${head}…(${kb}KB)"`
  })

// 把图片摘要（kind/len/preview）压成短标签，如 data(2229KB)。
// 公网 URL 的摘要没有 len，链接本体在 preview 里——此时直接显示链接，
// 否则只会渲染出一个光秃秃的 "url"（上传结果看不出到底解析成了什么）。
export const imgTag = (x?: { kind: string; len?: number; preview?: string } | null): string =>
  x ? `${x.kind}${x.len != null ? `(${Math.round(x.len / 1024)}KB)` : x.preview ? `(${x.preview})` : ''}` : '无'

// 输入框镜像层：把 /命令 与 @引用 作为「原子块」高亮，但显示其原始文字（不改名），
// 这样视觉长度 == 原始长度，光标零漂移；title 仍给出友好名。
// 同时返回每个块在原始串中的区间，供整体删除使用。
export interface TokenRange {
  start: number
  end: number
  kind: 'cmd' | 'ref'
}

export function getTokens(
  text: string,
  files: RefItem[],
  commands: ChatCommand[] = BUILTIN_COMMANDS,
): TokenRange[] {
  const names = commands.map((c) => c.name).join('|')
  const re = new RegExp(`(^|\\s)(/(?:${names}))(?=\\s|$)|(@\\d+)`, 'gi')
  const out: TokenRange[] = []
  let m: RegExpExecArray | null
  while ((m = re.exec(text))) {
    const start = m.index
    const lead = m[1]
    const cmd = m[2]
    const at = m[3]
    if (at) {
      const idx = Number(at.slice(1)) - 1
      if (idx >= 0 && idx < files.length) {
        out.push({ start, end: start + at.length, kind: 'ref' })
      }
    } else if (cmd) {
      const c = commands.find((x) => x.name === cmd.slice(1).toLowerCase())
      if (c) {
        const s = start + (lead ? lead.length : 0)
        out.push({ start: s, end: start + m[0].length, kind: 'cmd' })
      }
    }
  }
  return out
}

/**
 * 把技能正文与参考文件拼成"注入给模型的前缀"。
 * 参考文件保留原路径标记——技能正文里常写着「read references/xxx.txt」，
 * 带上路径标记模型才知道这段话对应哪个文件。
 */
// 审批弹窗里展示入参：模型给的是 JSON 字符串，原样贴出来又长又不好读，
// 能格式化就格式化；解析失败就原样展示（至少让人看得见它到底要干什么）。
export function prettyArgs(raw: string): string {
  try {
    return JSON.stringify(JSON.parse(raw), null, 2)
  } catch {
    return raw
  }
}

export function composeSkillPrompt(s: Skill): string {
  const parts = [s.content.trim()]
  if (s.refs?.length) {
    parts.push(
      s.refs
        .map((r) => `<reference path="${r.path}">\n${r.content}\n</reference>`)
        .join('\n\n'),
    )
  }
  return parts.filter(Boolean).join('\n\n')
}

// ---- 技能渐进式披露（P3，方案 §9.3）----
// 大技能不再把正文拼进消息，改发「先 read_skill」指令——token 成本与技能体积解耦。

/** 分档阈值：正文超过它、或带参考文件，就走渐进式。再小的正文省不出一次
 *  工具往返的成本，再大就该让模型按需自己拉。 */
export const SKILL_INLINE_MAX_CHARS = 1500

/** 该技能是否走渐进式披露（大技能：发指令让模型 read_skill，正文不进消息） */
export function isSkillLarge(s: Skill): boolean {
  return s.content.length > SKILL_INLINE_MAX_CHARS || (s.refs?.length ?? 0) > 0
}

/** 大技能的触发指令：只告诉模型「先读全文再照做」，正文与参考文件由它按需拉取 */
export function skillProgressivePrompt(s: Skill, userInput: string): string {
  const refs = s.refs?.length ? '（含全部参考文件）' : ''
  return [
    `[技能 /${s.trigger} 已触发。请先调用 read_skill（trigger="${s.trigger}"）读取技能全文${refs}，然后严格按技能的指示处理下面的用户输入。]`,
    userInput,
  ]
    .filter(Boolean)
    .join('\n\n')
}
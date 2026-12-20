// 锚点指令：/ 命令派发 + @ 引用解析
// 这是后续 Skill 系统的统一入口——新增技能只需往 COMMANDS 追加项。

// 模式类型以 api.ts 的 CmdMode 为唯一定义（含模式→能力槽/参数字段的映射表），
// 这里只做转发，避免同一概念出现第二份定义。
import type { CmdMode, Skill } from './api'
export type { CmdMode }

// 通用引用项：与文件类型解耦。今天只有图片，未来文本/PDF 直接加 kind 即可，
// 引用解析、内联预览、发送路由都不用改。
export type RefKind = 'image' | 'text' | 'file'
export interface RefItem {
  id: string
  kind: RefKind
  name: string
  /** image: 缩略图 dataURL；text: 首行片段展示用；file: 空，由 UI 画类型图标 */
  preview: string
  /** image: 原图 dataURL（发给模型）；text: 全文内容（注入提示词）；file: 可选原文 */
  data?: string
  size?: number
  /** file：原始文件对象，发送时读字节落盘工作空间 files/（输入框文件支持优化） */
  blob?: File
  /** text：内容超 256KB 被截断（chip 标注） */
  truncated?: boolean
  /** file（视频）：添加时抽帧的缩略图 dataURL，chip 上像图片一样预览 */
  videoThumb?: string
  /** file：来源已是工作空间内（右键「插入输入框」）——发送时不再重复落盘，直接引用 */
  savedPath?: { abs: string; rel: string | null }
}

export interface ChatCommand {
  name: string
  mode: CmdMode
  label: string
  desc: string
}

// 内置命令（切模式）。它们不是提示词型技能，所以**不进 skills 列表**（避免出现删不掉的特殊项），
// 只在 `/` 菜单里与用户技能一起展示。
// 注：不再单独提供 /vision——对话模式本身即多模态，上传图片即为识图问答。
export const BUILTIN_COMMANDS: ChatCommand[] = [
  { name: 'chat', mode: 'chat', label: '对话', desc: '普通聊天，附带图片即为识图问答' },
  { name: 'image', mode: 'image', label: '绘画', desc: '根据描述或参考图生成图片' },
  { name: 'video', mode: 'video', label: '视频', desc: '根据描述或参考图生成视频' },
]

/**
 * `/` 菜单用的完整命令列表 = **内置命令 + 用户技能**（内置排前）。
 *
 * 以前 `COMMANDS` 是硬编码常量、用户无法自定义；现在由这里合并产出，
 * 新增技能只需往技能库加一条（落成 skills/ 下的一个目录），输入组件无需改动。
 */
export function allCommands(skills: Skill[]): ChatCommand[] {
  const fromSkills: ChatCommand[] = skills
    .filter((s) => s.trigger.trim())
    .map((s) => ({
      name: s.trigger.trim().toLowerCase(),
      mode: s.mode ?? 'chat',
      label: s.name || s.trigger,
      desc: s.desc || s.content || '自定义技能',
    }))
  return [...BUILTIN_COMMANDS, ...fromSkills]
}

export interface ParsedInput {
  mode: CmdMode
  command?: string
  /** 去除 /命令 与 @引用 后的纯描述 */
  text: string
  /** 0-based 索引，指向上传图片数组 files */
  refIndices: number[]
}

const CMD_RE = /^\s*\/(\S+)/
const AT_RE = /@(\d+)/g

/** 解析输入：剥离 /命令 标记、提取 @N 引用，返回结构化结果。
 *  传 skills 时，用户自定义技能也能被识别（否则只认内置命令）。 */
export function parseInput(raw: string, skills: Skill[] = []): ParsedInput {
  let text = raw
  let mode: CmdMode = 'chat'
  let command: string | undefined

  const cmdMatch = text.match(CMD_RE)
  if (cmdMatch) {
    const name = cmdMatch[1].toLowerCase()
    const found = allCommands(skills).find((c) => c.name === name)
    if (found) {
      command = found.name
      mode = found.mode
      text = text.slice(cmdMatch[0].length)
    }
  }

  const refIndices: number[] = []
  let m: RegExpExecArray | null
  AT_RE.lastIndex = 0
  while ((m = AT_RE.exec(text))) {
    const idx = Number(m[1]) - 1
    if (idx >= 0) refIndices.push(idx)
  }
  return { mode, command, text: text.trim(), refIndices: [...new Set(refIndices)] }
}

/** 行首是否正在输入 / 命令（用于弹出命令菜单）；返回命令前缀（可能为空串）或 null */
export function getSlashToken(text: string): string | null {
  const m = text.match(/^\s*\/(\w*)$/)
  return m ? m[1] : null
}

/**
 * 光标前是否正在输入 @ 引用（用于弹出引用菜单）。
 * 收口触发条件：仅在「刚敲下 @、准备起一个新引用」时返回非 null（空串 ''），
 * 菜单列出全部已上传文件。其余情况返回 null：
 *  - @ 后已带数字（如 @1 前）：视为已完成的引用，不再弹菜单；
 *  - 光标右侧紧邻数字：说明落在某条 @N 的内部/末尾，也视为已存在引用。
 * 这样可避免“整条引用后还弹菜单、且只显示那一项”，并关闭“@ 与数字之间切换”的危险入口。
 */
export function getAtToken(text: string, caret: number): string | null {
  const before = text.slice(0, Math.max(0, caret))
  const after = text.slice(caret)
  const m = before.match(/@(\d*)$/)
  if (!m) return null
  if (m[1].length > 0) return null // @ 后已有数字 → 已完成引用
  if (/\d/.test(after[0] ?? '')) return null // 右侧紧邻数字 → 光标在 @N 内部
  return m[1] // 空串：菜单开，列出全部
}

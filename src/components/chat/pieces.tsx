// 锚点高亮 / 光标定位 / 点击命中 与 两个展示件（引用缩略图、媒体产出）。
// 纯展示、无业务状态，从 `ChatView.tsx` 拆出（见 `docs/巨石文件拆分计划.md`）。

import { convertFileSrc } from '@tauri-apps/api/core'
import type { ReactNode } from 'react'
import type { MediaResult } from '../../lib/api'
import type { ChatCommand, RefItem } from '../../lib/commands'
import { BUILTIN_COMMANDS } from '../../lib/commands'
import type { TokenRange } from '../../lib/anchor'
import { getTokens } from '../../lib/anchor'
import { IconFile } from '../icons'

export function highlightTokens(
  text: string,
  files: RefItem[],
  commands: ChatCommand[] = BUILTIN_COMMANDS,
): ReactNode[] {
  const tokens = getTokens(text, files, commands)
  const nodes: ReactNode[] = []
  let last = 0
  let k = 0
  for (const t of tokens) {
    if (t.start > last) nodes.push(text.slice(last, t.start))
    const piece = text.slice(t.start, t.end)
    if (t.kind === 'cmd') {
      nodes.push(
        <span className="tok-cmd" key={k++}>
          {piece}
        </span>,
      )
    } else {
      nodes.push(
        <span className="tok-ref" key={k++}>
          {piece}
        </span>,
      )
    }
    last = t.end
  }
  if (last < text.length) nodes.push(text.slice(last))
  return nodes
}

// 测量 textarea 中某个字符位置的像素坐标（mirror-div 技巧），用于把预览卡锚定到光标处。
export function getCaretCoordinates(el: HTMLTextAreaElement, position: number) {
  const style = getComputedStyle(el)
  const copy: string[] = [
    'boxSizing', 'width', 'height', 'overflowX', 'overflowY',
    'borderTopWidth', 'borderRightWidth', 'borderBottomWidth', 'borderLeftWidth',
    'paddingTop', 'paddingRight', 'paddingBottom', 'paddingLeft',
    'fontStyle', 'fontVariant', 'fontWeight', 'fontStretch',
    'fontSize', 'lineHeight', 'fontFamily',
    'textAlign', 'textTransform', 'textIndent',
    'letterSpacing', 'wordSpacing', 'tabSize',
    'whiteSpace', 'wordWrap', 'wordBreak',
  ]
  const div = document.createElement('div')
  div.style.position = 'absolute'
  div.style.visibility = 'hidden'
  div.style.whiteSpace = 'pre-wrap'
  div.style.wordWrap = 'break-word'
  div.style.overflow = 'hidden'
  for (const p of copy) (div.style as unknown as Record<string, string>)[p] = style[p as never]
  div.textContent = el.value.substring(0, position)
  const span = document.createElement('span')
  span.textContent = el.value.substring(position) || '.'
  div.appendChild(span)
  document.body.appendChild(div)
  const coords = {
    top: span.offsetTop + parseInt(style.borderTopWidth || '0', 10),
    left: span.offsetLeft + parseInt(style.borderLeftWidth || '0', 10),
    height: parseInt(style.lineHeight || '0', 10) || 18,
  }
  document.body.removeChild(div)
  return coords
}

// 按文件索引重写输入里的 @N 标记：`map(idx)` 返回 null=删除该标记，返回数字=替换为 @(n+1)。
export function rewriteRefTokens(
  input: string,
  files: RefItem[],
  map: (idx: number) => number | null,
): string {
  const tokens = getTokens(input, files)
    .filter((t) => t.kind === 'ref')
    .sort((a, b) => b.start - a.start) // 从后往前改，避免位移破坏前面的区间
  let out = input
  for (const t of tokens) {
    const idx = Number(out.slice(t.start, t.end).slice(1)) - 1
    const to = map(idx)
    const tok = to === null ? '' : `@${to + 1}`
    out = out.slice(0, t.start) + tok + out.slice(t.end)
  }
  return out
}

// 命中测试：把鼠标坐标换算成 textarea 内容坐标（含滚动），判断落在哪个 token 矩形内。
// 光标预览、悬浮预览、点击替换共用，保证“点哪块就是哪块”与高亮渲染一致。
export function hitTokenAt(
  ta: HTMLTextAreaElement,
  text: string,
  files: RefItem[],
  clientX: number,
  clientY: number,
): TokenRange | null {
  const rect = ta.getBoundingClientRect()
  const lx = clientX - rect.left + ta.scrollLeft
  const ly = clientY - rect.top + ta.scrollTop
  for (const t of getTokens(text, files)) {
    const a = getCaretCoordinates(ta, t.start)
    const b = getCaretCoordinates(ta, t.end)
    const top = a.top
    const bottom = a.top === b.top ? a.top + a.height : b.top + b.height
    const left = Math.min(a.left, b.left)
    const right = a.top === b.top ? b.left : Math.max(a.left, b.left)
    if (ly >= top - 2 && ly <= bottom + 2 && lx >= left - 2 && lx <= right + 2) return t
  }
  return null
}

// 预览卡锚点：引用项显示文件内容，命令显示中文说明
export type Peek =
  | { kind: 'ref'; item: RefItem; top: number; left: number }
  | { kind: 'cmd'; cmd: ChatCommand; top: number; left: number }

// 通用引用缩略图：图片出缩略图；视频出添加时抽帧的缩略图（真机反馈：要像
// 资源管理器那样有预览，解码失败回落文件图标）；文本与其它文件只出类型图标
// ——名字在旁边已有，内容不进 chip（真机反馈：只显示文件名.后缀）。
export function RefThumb({ item, className }: { item: RefItem; className?: string }) {
  if (item.kind === 'image') return <img className={className} src={item.preview} alt={item.name} />
  if (item.videoThumb)
    return (
      <span className={`${className ?? ''} ref-thumb-video`}>
        <img src={item.videoThumb} alt={item.name} />
        <span className="ref-thumb-play">▶</span>
      </span>
    )
  return <span className={`${className ?? ''} ref-thumb-file`}><IconFile /></span>
}

export function MediaView({ media }: { media: MediaResult }) {
  if (media.kind === 'b64') {
    return <img className="gen-img" src={`data:image/png;base64,${media.value}`} alt="生成结果" />
  }
  if (media.kind === 'url') {
    const raw = media.value
    // 本地保存的文件需要走 asset 协议才能在 WebView 里打开
    const src = /^https?:\/\//i.test(raw) ? raw : convertFileSrc(raw)

    if (/\.(png|jpe?g|gif|webp|avif)(\?|$)/i.test(raw)) {
      return <img className="gen-img" src={src} alt="生成结果" />
    }
    if (/\.(mp4|webm|mov|m4v)(\?|$)/i.test(raw)) {
      return <video className="gen-video" src={src} controls preload="metadata" />
    }
    return (
      <a className="gen-link" href={src} target="_blank" rel="noreferrer">
        打开 / 下载结果
      </a>
    )
  }
  if (media.kind === 'task') {
    return <span>已提交任务，ID：{media.value}</span>
  }
  return <pre className="gen-raw">{media.value.slice(0, 600)}</pre>
}

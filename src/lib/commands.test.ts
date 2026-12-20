// 锚点指令的回归测试。
//
// 为什么要测这三条：它们都是"改坏了当时看不出来，过几周才发现"的规则。
//  - `@` 菜单**何时弹**：弹错时机等于堵不住误触（见 commands.ts 里 getAtToken 的注释）；
//  - `/` 命令剥离与模式解析：模式判错会直接发到错误的能力槽；
//  - `@N` 去重：不去重会把同一张图当多张传。
//
// 只覆盖纯函数部分：字符串/数字进，字符串/对象出，无需 mock、无需 DOM。

import { describe, expect, it } from 'vitest'
import { getAtToken, parseInput, allCommands, BUILTIN_COMMANDS } from './commands'
import type { Skill } from './api'

describe('getAtToken —— @ 引用菜单的触发时机', () => {
  it('刚敲下 @ 时弹出（返回空串）', () => {
    expect(getAtToken('你好 @', 4)).toBe('')
  })

  it('@ 后已带数字时不再弹：视为已完成的引用', () => {
    // 光标在 @ 与 1 之间
    expect(getAtToken('@1', 1)).toBeNull()
    // 光标在整条引用之后
    expect(getAtToken('@12', 3)).toBeNull()
  })

  it('光标右侧紧邻数字时不弹：光标落在 @N 的内部', () => {
    expect(getAtToken('@3', 1)).toBeNull()
  })

  it('没有 @ 时不弹', () => {
    expect(getAtToken('你好', 2)).toBeNull()
    expect(getAtToken('a@b', 1)).toBeNull()
  })
})

describe('parseInput —— / 命令与 @ 引用', () => {
  const skills: Skill[] = [
    {
      id: 's1',
      trigger: '翻译',
      name: '翻译',
      desc: '翻译成英文',
      content: '把下文翻译成英文',
      mode: 'chat',
      refs: [],
      created_at: 0,
      updated_at: 0,
    },
  ]

  it('显式 /命令 决定目标模式，并剥离命令标记', () => {
    const r = parseInput('/image 一只猫', skills)
    expect(r.command).toBe('image')
    expect(r.mode).toBe('image')
    expect(r.text).toBe('一只猫')
  })

  it('用户自定义技能也能被识别（与内置命令合并）', () => {
    const names = allCommands(skills).map((c) => c.name)
    expect(names).toContain('chat')
    expect(names).toContain('翻译')
    expect(names.slice(0, BUILTIN_COMMANDS.length)).toEqual(BUILTIN_COMMANDS.map((c) => c.name))

    const r = parseInput('/翻译 你好', skills)
    expect(r.command).toBe('翻译')
    expect(r.text).toBe('你好')
  })

  it('@N 提取引用序号并去重（N 从 1 起，内部按 0 起）', () => {
    const r = parseInput('看看 @1 和 @1 还有 @3', skills)
    expect(r.refIndices).toEqual([0, 2])
  })

  it('没有命令时沿用默认模式，且文本原样保留', () => {
    const r = parseInput('  普通一句话  ', skills)
    expect(r.command).toBeUndefined()
    expect(r.mode).toBe('chat')
    expect(r.text).toBe('普通一句话')
  })
})

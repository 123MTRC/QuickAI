// 「工具（Agent）」区块：总开关、调用策略、最大轮数、逐项开关与运行参数。
//
// 从 `SettingsView.tsx` 拆出（计划见 `docs/巨石文件拆分计划.md`）。
// 本轮只做搬运：位置变了，逻辑一行未改。
//
// 注意：工具**清单**来自后端 `list_tools`（内置 + 插件声明），
// 这里只管"用不用"与"参数是多少"，不认识任何具体工具。

import { useState } from 'react'
import type { ReactNode } from 'react'
import type { AgentConfig, ToolInfo } from '../../lib/api'
import type { UiField } from '../../lib/api'

interface Props {
  tools: ToolInfo[]
  agentCfg: AgentConfig
  patchAgent: (p: Partial<AgentConfig>) => void
  toggleTool: (name: string, disabled: boolean) => void
  toggleToolEdit: (t: ToolInfo) => void
  /** 当前展开编辑的工具 key */
  toolEditing: string | null
  /** 按 UiField 渲染一个运行参数字段（编辑草稿仍在 SettingsView 里，避免状态分散） */
  renderToolField: (t: ToolInfo, f: UiField) => ReactNode
  doRescan: () => void
}

export default function ToolsSection({
  tools,
  agentCfg,
  patchAgent,
  toggleTool,
  toggleToolEdit,
  toolEditing,
  renderToolField,
  doRescan,
}: Props) {
  // 描述折叠状态：key = 工具 key（§19 工具卡降噪）
  const [descOpenSet, setDescOpenSet] = useState<Set<string>>(new Set())
  return (
    <div className="section">
      <h2>工具（Agent）</h2>
      <div className="hint" style={{ marginBottom: 8 }}>
        工具由程序内置或插件提供，这里控制每个工具是否开放给模型、以及运行参数。
        新增插件工具：把插件目录放到程序同级的 plugins/ 下，点「重新扫描」即可。
      </div>

      <label className="checkline">
        <input
          type="checkbox"
          checked={!!agentCfg.enabled}
          onChange={(e) => patchAgent({ enabled: e.target.checked })}
        />
        <span>启用工具调用（关闭后模型完全看不到工具，等同纯对话）</span>
      </label>

      <div className="field">
        <label>调用策略（tool_choice）</label>
        <select value={agentCfg.tool_choice} onChange={(e) => patchAgent({ tool_choice: e.target.value })}>
          <option value="auto">auto（模型自己判断要不要调，默认）</option>
          <option value="required">required（强制先调工具）</option>
          <option value="none">none（不给工具）</option>
        </select>
      </div>

      <div className="field">
        <label>最大轮数</label>
        <input
          type="number"
          min={1}
          max={20}
          value={agentCfg.max_rounds}
          onChange={(e) => patchAgent({ max_rounds: Number(e.target.value) || 6 })}
        />
      </div>
      <div className="hint">模型一次对话里最多跑几轮「调用工具 → 回填结果」，防止死循环。</div>

      <label className="checkline" style={{ marginTop: 8 }}>
        <input
          type="checkbox"
          checked={!!agentCfg.request_thinking}
          onChange={(e) => patchAgent({ request_thinking: e.target.checked })}
        />
        <span>请求思考过程（在对话里显示模型的思考内容）</span>
      </label>
      <div className="hint">
        显示模型的思考过程（默认折叠）。部分模型不支持，出现异常就关掉。
      </div>

      <div className="field" style={{ marginTop: 8 }}>
        <label>单次输出上限（max_tokens，0 = 用服务默认）</label>
        <input
          type="number"
          min={0}
          max={131072}
          value={agentCfg.max_output_tokens}
          onChange={(e) => patchAgent({ max_output_tokens: Number(e.target.value) || 0 })}
        />
      </div>
      <div className="hint">
        模型单次回复的长度上限。需要让它写大文件时建议设 16384。
      </div>

      <div className="field" style={{ marginTop: 8 }}>
        <label>并发 LLM 请求数（1 = 完全串行）</label>
        <input
          type="number"
          min={1}
          max={8}
          value={agentCfg.max_concurrent_llm}
          onChange={(e) => patchAgent({ max_concurrent_llm: Number(e.target.value) || 1 })}
        />
      </div>
      <div className="hint">
        同时进行的模型请求数，超出会排队等待。<b>免费 API 建议设 1-2</b>，超了会被限流。改动后重启生效。
      </div>

      <div className="field" style={{ marginTop: 8 }}>
        <label>服务错误自动续接次数（0 = 关闭）</label>
        <input
          type="number"
          min={0}
          max={10}
          value={agentCfg.max_error_retries}
          onChange={(e) => patchAgent({ max_error_retries: Number(e.target.value) || 0 })}
        />
      </div>
      <div className="hint">
        遇到限流、网络中断等临时错误时自动等待重试、接着跑完，无需手动「继续」；
        参数或密钥错误不会自动重试。
      </div>

      <label className="checkline" style={{ marginTop: 8 }}>
        <input
          type="checkbox"
          checked={agentCfg.memory}
          onChange={(e) => patchAgent({ memory: e.target.checked })}
        />
        <span>允许检索历史对话（让 Agent 能“回忆”以前聊过什么）</span>
      </label>
      <div className="hint">
        开启后模型可以调用检索工具，在<b>全部历史对话</b>里按关键词查找并引用片段（完全本地，不联网）。
        这属于跨会话读取，默认关闭；当前会话不会被检索（它的内容本来就在上下文里）。
      </div>

      <div className="hint" style={{ marginTop: 8 }}>
        共 {tools.length} 个工具（内置 {tools.filter((t) => t.source === 'builtin').length} 个）
      </div>
      {tools.length === 0 && (
        <div className="hint">
          还没有任何工具。工具由插件提供：把插件目录放到程序同级的 plugins/ 下，再点下方「重新扫描」。
        </div>
      )}
      {/* 与服务配置 / 公网图床同一套卡片骨架：标题行 + 按钮行，编辑区内联展开 */}
      {tools.map((t) => {
        const open = toolEditing === t.key
        // 描述折叠（§19 工具卡降噪）：默认两行截断，点击描述展开/收起
        const descOpen = descOpenSet.has(t.key)
        const toggleDesc = () =>
          setDescOpenSet((prev) => {
            const next = new Set(prev)
            if (next.has(t.key)) next.delete(t.key)
            else next.add(t.key)
            return next
          })
        return (
          <div className="provider-wrap" key={t.key}>
            <div className="provider-card" style={{ marginTop: 6 }}>
              <div className="row">
                <div>
                  <div className="name">
                    {t.name} · {t.source_name}
                    {!t.plugin_enabled && '（插件未启用，不生效）'}
                    {agentCfg.enabled && t.plugin_enabled && !t.disabled && ' ✓生效'}
                  </div>
                  <div
                    className={`url tool-desc${descOpen ? ' open' : ''}`}
                    title={descOpen ? '点击收起描述' : '点击展开完整描述'}
                    onClick={toggleDesc}
                  >
                    {t.description}
                  </div>
                </div>
                <div className="btn-row">
                  <button
                    className={`btn ${open ? 'primary' : ''}`}
                    onClick={() => toggleToolEdit(t)}
                  >
                    {open ? '保存' : '参数'}
                  </button>
                </div>
              </div>
              <label className="checkline" style={{ marginTop: 6 }}>
                <input
                  type="checkbox"
                  checked={!t.disabled}
                  onChange={(e) => toggleTool(t.name, !e.target.checked)}
                />
                <span>启用（取消后模型看不到这个工具）</span>
              </label>
            </div>
            {open && (
              <div className="provider-card editing">
                {t.config_ui.length === 0 ? (
                  <div className="hint">该工具没有可调的运行参数。</div>
                ) : (
                  t.config_ui.map((f) => renderToolField(t, f))
                )}
              </div>
            )}
          </div>
        )
      })}

      <button className="btn" style={{ marginTop: 8 }} onClick={doRescan}>
        重新扫描插件
      </button>
    </div>
  )
}

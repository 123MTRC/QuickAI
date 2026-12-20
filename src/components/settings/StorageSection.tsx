// 「数据存储」区块：内容库目录、常驻记忆、导出对话（Markdown）、一键备份。
//
// 从 `SettingsView.tsx` 拆出（计划见 `docs/巨石文件拆分计划.md`）。
//
// 导出与备份是**两件事**（前者给人看、后者可恢复），文案里必须说清，见 DEVELOPMENT §13.12。

import { useCallback, useEffect, useState } from 'react'
import { listAllMemories, deleteMemory, type MemoryRow } from '../../lib/api'

interface Props {
  /** 内容库当前目录；空串表示用默认的应用数据目录 */
  dataDirPath: string
  /** 是否便携模式（目录由 QUICKAI_HOME 决定，此处不可改） */
  portable: boolean
  dataDir: string | null
  onPickDataDir: () => void
  onResetDataDir: () => void
  onExport: () => void
  onBackup: () => void
}

/** 常驻记忆审查块（记忆方案阶段 3.5）：记忆必须可审查、可删除——
 *  模型经 remember 写入的一切都在这里列着，删一条少一条。 */
function MemoryList() {
  const [mems, setMems] = useState<MemoryRow[] | null>(null)
  const refresh = useCallback(() => {
    listAllMemories()
      .then(setMems)
      .catch((e) => {
        console.error(e)
        setMems([])
      })
  }, [])
  useEffect(refresh, [refresh])
  const remove = async (id: number) => {
    await deleteMemory(id).catch((e) => console.error(e))
    refresh()
  }
  return (
    <div className="field">
      <label>常驻记忆</label>
      {mems === null ? (
        <div className="hint">读取中…</div>
      ) : mems.length === 0 ? (
        <div className="hint">
          还没有长期记忆。开启「允许检索历史对话」后，模型会自动记住你的偏好与
          重要信息，新对话自动带上最重要的前 5 条。
        </div>
      ) : (
        <div className="memory-list">
          {mems.map((m) => (
            <div key={m.id} className="memory-item">
              <span className="memory-text">{m.fact}</span>
              <button className="btn danger icon" title="删除这条记忆" onClick={() => remove(m.id)}>
                ×
              </button>
            </div>
          ))}
          <div className="hint">
            共 {mems.length} 条。新对话自动注入前 5 条（按重要度）；删除立即生效。
          </div>
        </div>
      )}
    </div>
  )
}

export default function StorageSection({
  dataDirPath,
  portable,
  dataDir,
  onPickDataDir,
  onResetDataDir,
  onExport,
  onBackup,
}: Props) {
  return (
    <div className="section">
      <h2>数据存储</h2>

      <div className="field">
        <label>内容库目录（对话 / 技能 / 提示词）</label>
        <div className="btn-row">
          <span className="url" style={{ flex: 1, wordBreak: 'break-all' }}>
            {dataDirPath || '默认（应用数据目录）'}
          </span>
          {!portable && (
            <>
              <button className="btn" onClick={onPickDataDir}>
                更改…
              </button>
              {!!dataDir && (
                <button className="btn" onClick={onResetDataDir}>
                  恢复默认
                </button>
              )}
            </>
          )}
        </div>
        {portable && (
          <div className="hint">
            便携模式：数据目录由启动脚本指定，此处不可更改；整个程序文件夹可直接拷走。
          </div>
        )}
      </div>
      <div className="hint">
        更改目录时现有数据会自动一并迁移，无需重启；程序设置不随目录移动。
      </div>

      <MemoryList />

      <div className="btn-row" style={{ padding: '8px 0 0' }}>
        <button className="btn" onClick={onExport}>
          导出对话（Markdown）
        </button>
        <span className="hint">
          把全部对话导出成可读文本。清空消息不会丢记录，随时可以导出备份或交给别的工具当知识库。
        </span>
      </div>

      <div className="btn-row">
        <button className="btn" onClick={onBackup}>
          创建备份
        </button>
        <span className="hint">
          完整备份对话与设置，放回数据目录即可恢复使用（上面的导出只是给人看的
          文本，不能导回）；插件目录不参与备份。<b>备份含 API Key 明文</b>，注意保管；
          恢复步骤见备份目录里的「备份说明.txt」。
        </span>
      </div>
    </div>
  )
}

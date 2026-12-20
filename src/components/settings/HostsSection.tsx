// 「公网图床」区块：只配置图床服务（可增删改）。
// 实际用哪个图床在各模式的参数里，由对话输入框切换 —— 见 DEVELOPMENT §12.4。
//
// 从 `SettingsView.tsx` 拆出（计划见 `docs/巨石文件拆分计划.md`）。
// 本轮只做搬运：位置变了，逻辑一行未改。

import { useEffect, useState } from 'react'
import { Field } from '../Field'
import { listImageHostPresets } from '../../lib/api'
import type { ImageHostConfig, ImageHostPreset } from '../../lib/api'

interface Props {
  hosts: ImageHostConfig[]
  /** 正在编辑（或正在新增）的图床卡片；null 表示没有 */
  hostEditing: ImageHostConfig | null
  setHostEditing: (h: ImageHostConfig | null) => void
  newHost: () => ImageHostConfig
  toggleHostEdit: (h: ImageHostConfig) => void
  removeHost: (id: string) => void
}

export default function HostsSection({
  hosts,
  hostEditing,
  setHostEditing,
  newHost,
  toggleHostEdit,
  removeHost,
}: Props) {
  // 图床预设：来自独立的 JSON 配置（内置 + 数据目录里的外置清单）。
  // 为空 → 走原来的手填 7 项路径，行为与过去完全一致。
  const [presets, setPresets] = useState<ImageHostPreset[]>([])
  const [presetPath, setPresetPath] = useState('')
  // 点「新增图床」时先选类型；无预设时直接进手填卡片
  const [choosing, setChoosing] = useState(false)
  useEffect(() => {
    listImageHostPresets()
      .then((r) => {
        setPresets(r?.presets ?? [])
        setPresetPath(r?.external_path ?? '')
      })
      // 拿不到预设不算错误：退化成手填即可
      .catch(() => setPresets([]))
  }, [])

  // 选了某个预设：生成一张**已填好通用字段**的普通图床卡片。
  // 存下来的仍是 ImageHostConfig，预设不进入配置、不改存储结构。
  const applyPreset = (p: ImageHostPreset) => {
    setHostEditing({
      ...newHost(),
      name: p.name,
      endpoint: p.endpoint,
      file_field: p.file_field,
      url_path: p.url_path,
      auth_header: p.auth_header,
      expiration: p.expiration_default ?? 0,
    })
    setChoosing(false)
  }

  // 提示语不从"刚才选了哪个"推断，而是按 endpoint / name 反查预设 ——
  // 于是以前手填的 ImgBB 打开编辑时也能看到同样的提示。
  const presetByEndpoint = presets.find((p) => p.endpoint && p.endpoint === hostEditing?.endpoint)
  const presetByName = presets.find((p) => p.name && p.name === hostEditing?.name)
  const keyHint = presetByEndpoint?.key_hint || presetByName?.key_hint || undefined
  const endpointHint =
    !hostEditing?.endpoint && presetByName?.endpoint_user_input
      ? presetByName.endpoint_hint
      : undefined

  const renderHostCard = (h: ImageHostConfig, isNew = false) => {
    const set = (np: Partial<ImageHostConfig>) =>
      setHostEditing({ ...(hostEditing as ImageHostConfig), ...np })
    const showFields = !!hostEditing && hostEditing.id === h.id
    return (
      <div className="provider-wrap" key={isNew ? `new-${h.id}` : h.id}>
        <div className="provider-card">
          <div className="row">
            <div>
              <div className="name">{h.name || (isNew ? '(新图床)' : '(未命名)')}</div>
              <div className="url">{h.endpoint || '未填写接口地址'}</div>
            </div>
            <div className="btn-row">
              <button
                className={`btn ${hostEditing?.id === h.id ? 'primary' : ''}`}
                onClick={() => toggleHostEdit(h)}
              >
                {hostEditing?.id === h.id ? '保存' : '编辑'}
              </button>
              {isNew ? (
                <button className="btn" onClick={() => setHostEditing(null)}>
                  取消
                </button>
              ) : (
                <button className="btn danger" onClick={() => removeHost(h.id)}>
                  删除
                </button>
              )}
            </div>
          </div>

          {showFields && (
            <div className="provider-card editing">
              <Field label="名称" marginTop={0}>
                <input
                  value={hostEditing?.name ?? ''}
                  placeholder="例如 我的 ImgBB"
                  onChange={(ev) => set({ name: ev.target.value })}
                />
              </Field>
              <Field label="接口地址（endpoint）" hint={endpointHint}>
                <input
                  placeholder="完整上传 URL，如 https://api.imgbb.com/1/upload"
                  value={hostEditing?.endpoint ?? ''}
                  onChange={(ev) => set({ endpoint: ev.target.value })}
                />
              </Field>
              <Field label="API Key / Token（可选）" hint={keyHint}>
                <input
                  placeholder="取决于你的图床；无则留空"
                  value={hostEditing?.api_key ?? ''}
                  onChange={(ev) => set({ api_key: ev.target.value })}
                />
              </Field>
              <Field label="文件字段名">
                <input
                  placeholder="multipart 文件字段（默认 image）"
                  value={hostEditing?.file_field ?? ''}
                  onChange={(ev) => set({ file_field: ev.target.value })}
                />
              </Field>
              <Field label="URL 路径（JSON）">
                <input
                  placeholder="响应里取 URL 的点分隔路径（默认 data.url）"
                  value={hostEditing?.url_path ?? ''}
                  onChange={(ev) => set({ url_path: ev.target.value })}
                />
              </Field>
              <Field
                label="鉴权方式"
                hint={
                  <>
                    留空 = 标准 Bearer 头传 Key；自定义：<code>header:NAME</code>（请求头）或
                    <code>query:NAME</code>（URL 参数）。图片过期自动删除用下方「自动删除」。
                  </>
                }
              >
                <input
                  placeholder="空=Bearer；header:NAME / query:NAME"
                  value={hostEditing?.auth_header ?? ''}
                  onChange={(ev) => set({ auth_header: ev.target.value })}
                />
              </Field>
              <Field label="自动删除（秒，可选）">
                <input
                  type="number"
                  placeholder="0 = 不启用；3600 = 1 小时（范围 60-15552000）"
                  value={hostEditing?.expiration ?? 0}
                  onChange={(ev) => set({ expiration: Number(ev.target.value) || 0 })}
                />
              </Field>
            </div>
          )}
        </div>
      </div>
    )
  }

  return (
    <div className="section">
      <h2>公网图床</h2>
      <div className="hint" style={{ marginBottom: 8 }}>
        实际使用哪个图床，在对话输入框上传图片后的下拉里选择（默认不启用）。
      </div>
      {hosts.length === 0 && (
        <div className="hint" style={{ marginBottom: 8 }}>
          还没有图床，点下面「新增图床」添加一个（支持 ImgBB 与自定义图床）。
        </div>
      )}
      {hosts.map((h) => renderHostCard(h, false))}

      {/* 新增的图床（还没写入列表）单独渲染成一张卡片，复用「编辑/保存」单按钮 */}
      {hostEditing && !hosts.some((x) => x.id === hostEditing.id) &&
        renderHostCard(hostEditing, true)}

      {/* 选类型：有预设就先选（通用字段自动填好），没有就直接手填 */}
      {!hostEditing && !choosing && (
        <button
          className="btn"
          onClick={() => (presets.length ? setChoosing(true) : setHostEditing(newHost()))}
        >
          + 新增图床
        </button>
      )}
      {!hostEditing && choosing && (
        <div className="provider-card editing">
          <div className="hint" style={{ marginBottom: 6 }}>
            选择图床类型（通用字段已预填，通常只需填 Key）；也可以完全手填。
          </div>
          {presets.map((p) => (
            <button
              key={p.id}
              className="btn"
              style={{ marginRight: 6, marginBottom: 6 }}
              onClick={() => applyPreset(p)}
            >
              {p.name}
            </button>
          ))}
          <button
            className="btn"
            onClick={() => {
              setChoosing(false)
              setHostEditing(newHost())
            }}
          >
            自定义（手填）
          </button>
          <button className="btn" onClick={() => setChoosing(false)}>
            取消
          </button>
        </div>
      )}

      {presets.length > 0 && presetPath && (
        <div className="hint" style={{ marginTop: 8 }} title={presetPath}>
          自定义图床预设：在数据目录放置 <code>image_hosts.presets.json</code>（同名 id 覆盖内置）。
        </div>
      )}
    </div>
  )
}

// 把模型标识（可能是绝对路径，也可能是云端模型名）显示为短名。
// 云端模型名本身就是短名；本地 GGUF 是绝对路径，取末段文件名显示。
export const modelName = (m?: string): string => {
  const s = (m ?? '').trim()
  if (!s) return ''
  const seg = s.split(/[\\/]/).pop()
  return seg ?? s
}

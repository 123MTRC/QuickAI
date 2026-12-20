// 「语音」设置区块（§17 语音插件）：自动朗读开关 + 音频清理。
// 朗读的触发：消息旁 🔊 按钮（手动）/ 本开关（自动，回复完成后朗读最后一条）。
import { useEffect, useState } from 'react'
import { speak, voiceCleanup } from '../../lib/api'
import { notify, notifyError } from '../../lib/notify'

interface Props {}

/** 语音试听用的单例播放器（设置页与聊天区互不影响） */
let probeAudio: HTMLAudioElement | null = null

export default function VoiceSection(_props: Props) {
  const [testing, setTesting] = useState(false)

  // 卸载时停掉试听
  useEffect(
    () => () => {
      probeAudio?.pause()
      probeAudio = null
    },
    [],
  )

  const testSpeak = async () => {
    if (testing) {
      probeAudio?.pause()
      probeAudio = null
      setTesting(false)
      return
    }
    setTesting(true)
    try {
      const r = await speak('你好，这是语音插件的试听。引擎优先使用 edge-tts 在线合成，断网时自动降级为 Windows 离线语音。')
      probeAudio?.pause()
      probeAudio = new Audio(`data:${r.mime};base64,${r.audio_base64}`)
      probeAudio.onended = () => setTesting(false)
      await probeAudio.play().catch((e) => {
        setTesting(false)
        notifyError(`播放失败：${e}`)
      })
    } catch (e) {
      setTesting(false)
      notifyError(String(e))
    }
  }

  const cleanup = async () => {
    const n = await voiceCleanup().catch(() => 0)
    notify(n > 0 ? `已清理 ${n} 个音频文件` : '没有可清理的音频')
  }

  return (
    <div className="section">
      <h2>语音</h2>
      <div className="hint">
        朗读由 <b>voice-tool</b> 插件提供（plugins/voice-tool，需先运行其中的
        setup.bat 安装引擎）。edge-tts 在线引擎优先（微软神经语音），断网自动
        降级为 Windows 离线语音。
        <b>自动朗读开关与音色/语速在「服务配置」的语音工具插件卡片里设置。</b>
        长回复只朗读前 2000 字，播放中再次点击可停止。
      </div>

      <div className="btn-row" style={{ padding: '8px 0 0' }}>
        <button className="btn" onClick={testSpeak}>
          {testing ? '⏹ 停止试听' : '▶ 试听'}
        </button>
        <button className="btn" onClick={cleanup}>
          清理音频文件
        </button>
        <span className="hint">
          音频保存在数据目录 voice/ 下（自动滚动保留最近 50 个），
          「清理音频文件」会全部删掉。
        </span>
      </div>
    </div>
  )
}

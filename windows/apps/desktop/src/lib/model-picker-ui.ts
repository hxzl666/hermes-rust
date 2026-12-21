export interface ReasoningLevel {
  value: string
  /** 弹层内中文标签（截图原文）。 */
  label: string
  /** 输入框按钮上的短标签（Ultra-Max 风格）。 */
  short: string
}

export const REASONING_LEVELS: readonly ReasoningLevel[] = [
  { value: 'minimal', label: '最小', short: 'Minimal' },
  { value: 'low', label: '低', short: 'Low' },
  { value: 'medium', label: '中', short: 'Medium' },
  { value: 'high', label: '高', short: 'High' },
  { value: 'xhigh', label: '极高', short: 'XHigh' },
  { value: 'max', label: '最高', short: 'Max' },
  { value: 'ultra-max', label: '超高（此路由实际发送 最高）', short: 'Ultra-Max' }
]

export function reasoningButtonLabel(effort: string, showReasoning = true): string {
  if (!showReasoning) return '关闭'
  const clean = String(effort || '').trim().toLowerCase()
  if (!clean || clean === 'none') return clean === 'none' ? '关闭' : '默认'
  const level = REASONING_LEVELS.find(item => item.value === clean)
  return level?.short ?? clean
}

const BRAND_CASING: Record<string, string> = {
  deepseek: 'DeepSeek',
  muse: 'Muse',
  minimax: 'MiniMax',
  mimo: 'MiMo',
  claude: 'Claude',
  haiku: 'Haiku',
  gemini: 'Gemini',
  gpt: 'GPT',
  qwen: 'Qwen',
  glm: 'GLM',
  kimi: 'Kimi',
  llama: 'Llama',
  grok: 'Grok',
  spark: 'Spark',
  ember: 'Ember',
  flash: 'Flash',
  contributor: 'Contributor',
  free: 'Free'
}

function prettyToken(token: string): string {
  const lower = token.toLowerCase()
  if (BRAND_CASING[lower]) return BRAND_CASING[lower]
  if (/^v?\d/.test(lower)) return lower.charAt(0).toUpperCase() + lower.slice(1)
  return lower.charAt(0).toUpperCase() + lower.slice(1)
}

/** 从模型 ID 推导徽章（FLASH / ULTRA-MAX），与截图一致。 */
export function deriveModelBadge(modelId: string): string {
  const id = String(modelId || '').trim().toLowerCase()
  if (!id) return ''
  if (/(^|[-_/])flash($|[-_/])/.test(id) || id.endsWith('-flash')) return 'FLASH'
  if (id.includes('ember')) return 'ULTRA-MAX'
  return ''
}

/** 模型 ID -> 截图中可读的显示名（如 deepseek-v4.1-flash -> DeepSeek V4.1）。 */
export function prettifyModelName(modelId: string): string {
  const raw = String(modelId || '').trim()
  if (!raw) return ''
  let tokens = raw.split(/[-_/]+/).filter(Boolean)
  // 模型 ID 末尾的 -flash 是徽章信息，不重复进名称（如 deepseek-v4.1-flash -> DeepSeek V4.1）。
  if (tokens.length > 1 && tokens[tokens.length - 1].toLowerCase() === 'flash') tokens = tokens.slice(0, -1)
  return tokens.map(prettyToken).join(' ')
}

/** 收藏优先排序（保持原列表中相对顺序）。 */
export function sortModelsFavoritesFirst<T extends { model: string }>(items: readonly T[], favorites: readonly string[]): T[] {
  const fav = new Set(favorites)
  const first = items.filter(item => fav.has(item.model))
  const rest = items.filter(item => !fav.has(item.model))
  return [...first, ...rest]
}

export function filterModelOptions<T extends { model: string; displayName?: string; providerName?: string }>(
  items: readonly T[],
  query: string
): T[] {
  const q = query.trim().toLowerCase()
  if (!q) return [...items]
  return items.filter(item => {
    const badge = deriveModelBadge(item.model).toLowerCase()
    return (
      item.model.toLowerCase().includes(q) ||
      (item.displayName ?? '').toLowerCase().includes(q) ||
      (item.providerName ?? '').toLowerCase().includes(q) ||
      badge.includes(q)
    )
  })
}

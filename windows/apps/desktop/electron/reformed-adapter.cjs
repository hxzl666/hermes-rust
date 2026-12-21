'use strict'
// Reformed 适配层（v0.2.3）：在主进程内起一个仅回环的 HTTP + WebSocket 服务，
// 冒充官方 Hermes 后端契约（/api/* REST + /api/ws JSON-RPC 事件），
// 把聊天桥接到 Rust reformed 网关的 OpenAI 兼容接口：
//   GET  {gateway}/v1/models
//   POST {gateway}/v1/chat/completions  (stream=true, SSE)
// 渲染层零改动：window.hermesDesktop.api() 仍走 baseUrl，聊天仍走 wsUrl。
// 会话/配置/定时任务/档案在本机 userData 下持久化；网关不支持的功能
// 返回形状正确但为空的数据，绝不抛未捕获异常把界面打崩。
const crypto = require('node:crypto')
const { StringDecoder } = require('node:string_decoder')
const fs = require('node:fs')
const http = require('node:http')
const https = require('node:https')
const path = require('node:path')

const PROVIDER_SLUG = 'reformed'
const PROVIDER_NAME = 'Reformed 网关'
const UNSUPPORTED = '当前网关模式不支持此功能'
// Victor 模型链（2026-12-20）：主 deepseek，fallback 依次 ember/spark1.2/spark1.3。
// glm-5.3 在 newapi 无渠道不加；禁止 big-pickle/gpt-4o-mini 硬编码兜底。
const MODEL_CHAIN = ['deepseek-v4.1-flash', 'muse-ember-1.1', 'muse-spark-1.2-contributor', 'muse-spark-1.3-contributor']
const BANNED_MODELS = new Set(['glm-5.3', 'big-pickle', 'gpt-4o-mini'])
function isBanned(m) { return typeof m === 'string' && BANNED_MODELS.has(m.trim().toLowerCase()) }
// 推理强度：界面 7 档 -> 配置值。超高是展示别名，实际发给网关时封顶到 max。
const REASONING_EFFORTS = ['', 'none', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max', 'ultra-max']
function mapReasoningEffort(effort) {
  const clean = String(effort || '').trim().toLowerCase()
  if (!clean) return ''
  if (clean === 'none') return 'none'
  if (clean === 'ultra-max') return 'max'
  if (!['minimal', 'low', 'medium', 'high', 'xhigh', 'max'].includes(clean)) return ''
  return clean
}
// 思考开关与推理强度共同决定发给网关的 reasoning_effort：
// 关闭思考（display.show_reasoning=false）一律发送 none；超高（ultra-max）实际封顶发 max。
function reasoningRequestFields(config) {
  const show = config?.display?.show_reasoning !== false
  const raw = String(config?.agent?.reasoning_effort || '').trim()
  const mapped = show ? mapReasoningEffort(raw) : 'none'
  return mapped ? { reasoning_effort: mapped } : {}
}
// MoA 预设：并行询问链上模型（非流式），取最长非空回复。仅保存选择；不伪造多模型综合。
const MOA_PRESETS = {
  default: {
    label: 'MoA: default',
    models: ['deepseek-v4.1-flash', 'muse-ember-1.1', 'muse-spark-1.2-contributor']
  }
}
const MOA_PRESET_IDS = Object.keys(MOA_PRESETS)
function sanitizeCustomModels(raw) {
  const out = []
  const seen = new Set()
  for (const item of Array.isArray(raw) ? raw : []) {
    if (!isRecord(item)) continue
    const id = typeof item.id === 'string' ? item.id.trim().slice(0, 128) : ''
    if (!id || seen.has(id) || isBanned(id)) continue
    seen.add(id)
    const name = typeof item.name === 'string' ? item.name.trim().slice(0, 120) : ''
    out.push({ id, name: name || id })
  }
  return out.slice(0, 200)
}
function sanitizeFavorites(raw) {
  return [...new Set((Array.isArray(raw) ? raw : [])
    .map(v => (typeof v === 'string' ? v.trim().slice(0, 128) : ''))
    .filter(v => v && !isBanned(v)))].slice(0, 200)
}
function sanitizeMoa(raw) {
  const preset = typeof raw?.preset === 'string' ? raw.preset.trim() : ''
  return { preset: MOA_PRESET_IDS.includes(preset) ? preset : '' }
}
// 环境变量目录：密码与登录/网页访问页展示已知键（未设置也可直接填写）；保存仍走 /api/env 加密落盘。
function envCatalogEntry(key, description, category = 'provider', url = null) {
  return { key, description, category, url }
}
const ENV_CATALOG = [
  envCatalogEntry('OPENAI_API_KEY', 'OpenAI API 密钥（服务商密钥，仅本机加密保存）'),
  envCatalogEntry('ANTHROPIC_API_KEY', 'Anthropic API 密钥（服务商密钥，仅本机加密保存）'),
  envCatalogEntry('DEEPSEEK_API_KEY', 'DeepSeek API 密钥（服务商密钥，仅本机加密保存）'),
  envCatalogEntry('DASHSCOPE_API_KEY', 'DashScope（Qwen）API 密钥（服务商密钥，仅本机加密保存）'),
  envCatalogEntry('GEMINI_API_KEY', 'Gemini API 密钥（服务商密钥，仅本机加密保存）'),
  envCatalogEntry('OPENROUTER_API_KEY', 'OpenRouter API 密钥（服务商密钥，仅本机加密保存）'),
  envCatalogEntry('ZAI_API_KEY', 'GLM / Z.AI API 密钥（服务商密钥，仅本机加密保存）'),
  envCatalogEntry('MINIMAX_API_KEY', 'MiniMax API 密钥（服务商密钥，仅本机加密保存）'),
  envCatalogEntry('KIMI_API_KEY', 'Kimi / Moonshot API 密钥（服务商密钥，仅本机加密保存）'),
  envCatalogEntry('NOUS_API_KEY', 'Nous Portal API 密钥（服务商密钥，仅本机加密保存）'),
  envCatalogEntry('TAVILY_API_KEY', 'Tavily 搜索 API 密钥（网页搜索/提取，仅本机加密保存；网关模式由外部网关消费）', 'web'),
  envCatalogEntry('EXA_API_KEY', 'Exa 搜索 API 密钥（网页搜索/提取，仅本机加密保存；网关模式由外部网关消费）', 'web'),
  envCatalogEntry('FIRECRAWL_API_KEY', 'Firecrawl 抓取 API 密钥（网页提取，仅本机加密保存；网关模式由外部网关消费）', 'web'),
  envCatalogEntry('JINA_API_KEY', 'Jina Reader API 密钥（网页提取，仅本机加密保存；网关模式由外部网关消费）', 'web'),
  envCatalogEntry('SERPER_API_KEY', 'Serper 搜索 API 密钥（网页搜索，仅本机加密保存；网关模式由外部网关消费）', 'web'),
  envCatalogEntry('BRAVE_SEARCH_API_KEY', 'Brave Search API 密钥（网页搜索，仅本机加密保存；网关模式由外部网关消费）', 'web'),
  envCatalogEntry('FAL_KEY', 'fal.ai 图片生成密钥（工具密钥，仅本机加密保存）', 'tool'),
  envCatalogEntry('ELEVENLABS_API_KEY', 'ElevenLabs 语音密钥（工具密钥，仅本机加密保存）', 'tool'),
  envCatalogEntry('GITHUB_TOKEN', 'GitHub 访问令牌（工具密钥，仅本机加密保存）', 'tool')
]
const ENV_CATALOG_MAP = new Map(ENV_CATALOG.map(entry => [entry.key, entry]))
// 辅助模型只有这两个任务在本机有真消费方：vision=带图轮次改用该模型，
// title_generation=首轮后用该模型生成会话标题。其余任务（web_extract/
// compression/session_search/skills_hub/approval/mcp/curator）网关模式下
// 没有执行点，不接受存储、命令中心也不展示，免得存了不用假装生效。
const AUX_TASKS = ['vision', 'title_generation']
// display.personality 内置风格 -> 系统提示文案（none/default/空 = 不注入）。
const PERSONALITY_PROMPTS = {
  helpful: '乐于助人：主动、耐心，尽量把事情办成并给出可执行的下一步。',
  concise: '简洁：直截了当，少废话，能一句说清不说两句。',
  technical: '技术型：精确、重细节与证据，术语用准，结论附依据。',
  creative: '有创意：发散联想，给出新颖但可落地的想法。',
  teacher: '老师：循序渐进讲解，先原理后例子，确认对方跟上。',
  kawaii: '可爱：语气软萌亲切，但内容仍要准确有用。',
  catgirl: '猫娘：带猫娘口癖（如句尾加「喵」），但内容仍要准确有用。',
  pirate: '海盗：用海盗腔调说话，但内容仍要准确有用。',
  shakespeare: '莎士比亚：用莎剧式文风与修辞，但意思要清楚。',
  surfer: '冲浪手：轻松随性的冲浪腔，但内容仍要准确有用。',
  noir: '黑色电影：冷峻的侦探独白腔，但内容仍要准确有用。',
  uwu: 'uwu：软萌撒娇的 uwu 腔，但内容仍要准确有用。',
  philosopher: '哲学家：追问前提与本质，思辨但落点明确。',
  hype: '热血：高能量、鼓劲的语气，但不夸大事实。'
}
function personalityPrompt(value) {
  const name = String(value || '').trim().toLowerCase()
  if (!name || name === 'none' || name === 'default') return ''
  return `助手风格（personality=${name}）：${PERSONALITY_PROMPTS[name] || `请按「${name}」这一风格回复。`}`
}

// 灾难性命令硬拒绝清单（任何审批模式下都不得自动执行）。
const CATASTROPHIC_COMMAND_RULES = [
  ['rm -rf /', /(?:^|[;&|\s"'`])rm\s+(?:-[a-zA-Z]*[rf][a-zA-Z]*\s+)+(?:--no-preserve-root\s+)?\/(?:\s|\*|$|[;&|"'`])/i],
  ['mkfs', /\bmkfs(?:\.\w+)?\b/i],
  ['dd 写入块设备', /\bdd\b[^\n;&|]*\bof=\/dev\/(?!null\b)[A-Za-z0-9_./-]+/i],
  ['fork bomb', /:\(\)\s*\{\s*:\s*\|\s*:\s*&\s*\}\s*;\s*:/],
  ['shutdown/reboot', /\b(?:shutdown|reboot|poweroff|halt)\b|\binit\s+[06]\b/i],
  ['格式化磁盘', /\bformat\s+[a-zA-Z]:/i]
]
function catastrophicCommandMatch(text) {
  const value = typeof text === 'string' ? text : JSON.stringify(text ?? '')
  if (!value) return null
  for (const [name, re] of CATASTROPHIC_COMMAND_RULES) {
    if (re.test(value)) return name
  }
  return null
}
function approvalModeOf(config) {
  const mode = String(config?.approvals?.mode || '').trim().toLowerCase()
  if (mode === 'yolo') return 'yolo'
  if (mode === 'smart') return 'smart'
  return 'manual'
}
function approvalPolicyPrompt(config) {
  const mode = approvalModeOf(config)
  const allowlist = Array.isArray(config?.command_allowlist)
    ? config.command_allowlist.map(v => String(v).trim()).filter(Boolean).slice(0, 200)
    : []
  const lines = []
  if (mode === 'yolo') {
    lines.push('审批模式 yolo：常规工具/命令可自动批准；但灾难性命令（见下方拒绝清单）必须拒绝并先询问用户，绝不自动执行。')
  } else if (mode === 'smart') {
    lines.push('审批模式 smart：只读、查询类安全操作可自动执行；任何破坏性、删除、覆盖写入、系统设置修改、提权或对外发送副作用的操作，必须先询问用户并等待明确批准。')
  } else {
    lines.push('审批模式 manual：执行任何工具调用或命令（尤其是可能修改/删除文件、系统设置、执行 shell 命令）前，必须先向用户说明并询问，等待用户明确批准后才可继续。')
  }
  lines.push(
    `灾难性命令拒绝清单（任何模式都必须拒绝）：${CATASTROPHIC_COMMAND_RULES.map(([name]) => name).join('、')}。`
  )
  lines.push(
    allowlist.length
      ? `命令白名单（无需询问即可执行）：${allowlist.join('；')}`
      : '命令白名单：（空，未预授权任何命令）'
  )
  lines.push(
    `私有/本地 URL 访问：${config?.security?.allow_private_urls === true ? '允许' : '禁止'}；浏览器私有 URL：${config?.browser?.allow_private_urls === true ? '允许' : '禁止'}（私有 URL 自动本地化：${config?.browser?.auto_local_for_private_urls !== false ? '开' : '关'}）。`
  )
  lines.push(
    `浏览器选项：headless=${config?.browser?.headless === true ? '开' : '关'}${config?.browser?.user_agent ? `；User-Agent=${String(config.browser.user_agent).slice(0, 200)}` : ''}（网关模式仅写入策略提示，桌面端不启动浏览器）。`
  )
  return lines.join('\n')
}
function redactSecretsText(text) {
  if (typeof text !== 'string' || !text) return text
  return text
    .replace(/\bsk-[A-Za-z0-9_-]{6,}\b/g, 'sk-••••')
    .replace(/\bBearer\s+[A-Za-z0-9._~+/=-]{6,}/gi, 'Bearer ••••')
    .replace(/\b(?:ghp|gho|ghu|ghs)_[A-Za-z0-9]{12,}\b/g, 'gh•_••••')
    .replace(/\bgithub_pat_[A-Za-z0-9_]{12,}\b/g, 'github_pat_••••')
    .replace(/\bxox[baprs]-[A-Za-z0-9-]{8,}\b/g, 'xox•-••••')
    .replace(/\bAKIA[0-9A-Z]{12,}\b/g, 'AKIA••••')
    .replace(/\bAIza[0-9A-Za-z_-]{16,}\b/g, 'AIza••••')
}
// 备份导出时剥离配置里的密钥类值（尤其 MCP server 的 env/headers 与
// 任何键名像 secret/token/password/api_key 的字符串值）。
const BACKUP_SECRET_KEY_RE = /(?:secret|token|password|passwd|api[_-]?key|credential|authorization|private[_-]?key|access[_-]?key)/i
function sanitizeConfigForBackup(value, pathKeys = []) {
  if (Array.isArray(value)) return value.map(item => sanitizeConfigForBackup(item, pathKeys))
  if (typeof value === 'string') return redactSecretsText(value)
  if (!isRecord(value)) return value
  const inMcpServers = pathKeys.includes('mcp_servers')
  const out = {}
  for (const [key, val] of Object.entries(value)) {
    if (['__proto__', 'constructor', 'prototype'].includes(key)) continue
    if (inMcpServers && (key === 'env' || key === 'headers')) continue
    if (BACKUP_SECRET_KEY_RE.test(key) && typeof val !== 'boolean') continue
    out[key] = sanitizeConfigForBackup(val, [...pathKeys, key])
  }
  return out
}
const TOOLSET_CATALOG = [
  { name: 'web', label: '网页搜索与提取', description: 'web_search、web_extract', tools: ['web_search', 'web_extract'] },
  { name: 'search', label: '仅网页搜索', description: '只做搜索不做正文抓取', tools: ['web_search'] },
  { name: 'terminal', label: '终端', description: '执行命令与进程管理', tools: ['terminal', 'process'] },
  { name: 'file', label: '文件', description: '读、写、补丁与检索文件', tools: ['read_file', 'write_file', 'patch', 'search'] },
  { name: 'browser', label: '浏览器', description: '浏览器自动化（CDP）', tools: ['browser_exec', 'browser_cdp', 'browser_dialog', 'browser_vault'] },
  { name: 'vision', label: '视觉', description: '图片分析', tools: ['vision_analyze'] },
  { name: 'image_gen', label: '图片生成', description: '生成图片', tools: ['image_generate'] },
  { name: 'skills', label: '技能', description: '技能列表与查看', tools: ['skills_list', 'skill_view'] },
  { name: 'skills_hub', label: '技能中心', description: '在线技能仓库', tools: ['skill_hub'] },
  { name: 'todo', label: '任务清单', description: '多步任务规划', tools: ['todo'] },
  { name: 'memory', label: '记忆', description: '跨会话记忆与用户画像', tools: ['memory'] },
  { name: 'session_search', label: '会话搜索', description: '搜索历史会话', tools: ['session_search'] },
  { name: 'tts', label: '文字转语音', description: '语音合成', tools: ['text_to_speech'] },
  { name: 'cronjob', label: '定时任务', description: '定时任务管理', tools: ['cronjob'] },
  { name: 'messaging', label: '消息平台', description: '通过消息平台发送消息', tools: ['send_message'] },
  { name: 'delegation', label: '子智能体', description: '派生子智能体', tools: ['delegate_task'] },
  { name: 'code_execution', label: '代码执行', description: '隔离执行 Python 代码', tools: ['execute_code'] },
  { name: 'debugging', label: '调试组合', description: 'terminal + web + file', tools: ['terminal', 'web_search', 'web_extract', 'read_file', 'write_file', 'patch'] },
  { name: 'safe', label: '安全组合', description: 'web + vision（不含终端）', tools: ['web_search', 'web_extract', 'vision_analyze'] }
]
const OAUTH_PROVIDER_CATALOG = [
  { id: 'nous', name: 'Nous Portal', cli_command: 'hermes auth add nous', docs_url: 'https://hermes-agent.nousresearch.com/docs/providers/nous', flow: 'external' },
  { id: 'anthropic', name: 'Anthropic Claude', cli_command: 'hermes auth add anthropic', docs_url: 'https://hermes-agent.nousresearch.com/docs/providers/anthropic', flow: 'external' },
  { id: 'openai-codex', name: 'OpenAI Codex', cli_command: 'hermes auth add openai-codex', docs_url: 'https://hermes-agent.nousresearch.com/docs/providers/codex', flow: 'external' },
  { id: 'minimax-oauth', name: 'MiniMax', cli_command: 'hermes auth add minimax-oauth', docs_url: 'https://hermes-agent.nousresearch.com/docs/providers/minimax', flow: 'external' },
  { id: 'claude-code', name: 'Claude Code', cli_command: 'hermes auth add claude-code', docs_url: 'https://hermes-agent.nousresearch.com/docs/providers/claude-code', flow: 'external' },
  { id: 'qwen-oauth', name: 'Qwen Code', cli_command: 'hermes auth add qwen-oauth', docs_url: 'https://hermes-agent.nousresearch.com/docs/providers/qwen', flow: 'external' }
]
function sanitizeConfig(c) {
  const str = (o, k) => { if (o && typeof o[k] !== 'string') o[k] = '' }
  const section = (k) => { if (!isRecord(c[k])) c[k] = {}; return c[k] }
  const bool = (o, k, d) => { o[k] = typeof o[k] === 'boolean' ? o[k] : d }
  const int = (o, k, d, min, max) => {
    const n = Number(o[k])
    o[k] = Number.isFinite(n) ? Math.floor(n) : d
    if (min !== undefined) o[k] = Math.max(min, o[k])
    if (max !== undefined) o[k] = Math.min(max, o[k])
  }
  const numOr = (o, k, d, min, max) => {
    const n = Number(o[k])
    o[k] = Number.isFinite(n) ? n : d
    if (min !== undefined) o[k] = Math.max(min, o[k])
    if (max !== undefined) o[k] = Math.min(max, o[k])
  }
  str(c, 'model'); str(c, 'timezone')
  for (const sec of ['agent','display','terminal','stt','voice','memory','notifications','approvals','security','browser','checkpoints','context','compression','tts','stt_local','delegation','tool_output','code_execution']) {
    if (!isRecord(c[sec])) c[sec] = {}
  }
  for (const sec of ['tts','stt']) {
    c[sec] = isRecord(c[sec]) ? c[sec] : {}
    for (const sub of ['edge','openai','elevenlabs','local']) {
      if (!isRecord(c[sec][sub])) c[sec][sub] = {}
    }
  }
  if (!isRecord(c.mcp_servers)) c.mcp_servers = {}
  c.mcp_servers = Object.fromEntries(Object.entries(c.mcp_servers).filter(([k, v]) => k && !['__proto__','constructor','prototype'].includes(k) && isRecord(v)))
  str(c.agent, 'reasoning_effort'); str(c.agent, 'service_tier'); str(c.agent, 'image_input_mode')
  c.agent.reasoning_effort = String(c.agent.reasoning_effort || '').trim().toLowerCase()
  if (!REASONING_EFFORTS.includes(c.agent.reasoning_effort)) c.agent.reasoning_effort = ''
  str(c.display, 'personality'); str(c.display, 'skin')
  str(c.terminal, 'cwd')
  // 已摘除的假成功字段：旧状态里残留也删掉，不再可改不生效。
  delete c.stt.provider; delete c.voice.auto_tts
  delete c.terminal.backend; delete c.terminal.timeout
  delete c.terminal.persistent_shell; delete c.terminal.env_passthrough
  if (c.timezone) { try { new Intl.DateTimeFormat('zh-CN', { timeZone: c.timezone }) } catch { c.timezone = '' } }
  int(c.agent, 'max_turns', 90, 1, 10000)
  numOr(c.voice, 'max_recording_seconds', 120, 1, 3600)
  int(c, 'model_context_length', 0, 0, 10000000)

  // 安全与审批：既持久化也真正进入系统提示词 / 日志与会话脱敏。
  const approvals = section('approvals')
  const rawMode = String(approvals.mode || '').trim().toLowerCase()
  approvals.mode = ['manual', 'smart', 'yolo'].includes(rawMode) ? rawMode : 'manual'
  numOr(approvals, 'timeout', 120, 1, 3600)
  approvals.timeout = Math.floor(approvals.timeout)
  bool(approvals, 'mcp_reload_confirm', true)
  const rawAllow = c.command_allowlist
  const allow = Array.isArray(rawAllow)
    ? rawAllow
    : (typeof rawAllow === 'string' ? rawAllow.split(/[\n,]+/) : [])
  c.command_allowlist = [...new Set(allow.map(v => String(v ?? '').trim()).filter(Boolean))].slice(0, 500)
  const security = section('security')
  bool(security, 'redact_secrets', true)
  bool(security, 'allow_private_urls', false)
  const browser = section('browser')
  bool(browser, 'allow_private_urls', false)
  bool(browser, 'auto_local_for_private_urls', true)
  bool(browser, 'headless', false)
  str(browser, 'user_agent')
  browser.user_agent = browser.user_agent.trim().slice(0, 500)
  const checkpoints = section('checkpoints')
  bool(checkpoints, 'enabled', true)
  int(checkpoints, 'max_snapshots', 20, 1, 1000)

  bool(c.display, 'show_reasoning', true); bool(c.memory, 'memory_enabled', true)
  bool(c.memory, 'user_profile_enabled', true); bool(c.stt, 'enabled', false)
  bool(c.notifications, 'enabled', true); bool(c.notifications, 'task_complete', true)
  bool(c.notifications, 'error', true); bool(c.notifications, 'sound', false)
  if (!['auto','native','text'].includes(c.agent.image_input_mode)) c.agent.image_input_mode = 'auto'
  if (typeof c.model === 'string') c.model = c.model.trim()

  // 其余设置页字段：持久化并在界面展示（没有本机执行点的字段在描述中如实说明）。
  int(c.memory, 'memory_char_limit', 2200, 100, 1000000)
  int(c.memory, 'user_char_limit', 1375, 100, 1000000)
  if (!['', 'builtin', 'honcho'].includes(String(c.memory.provider || '').trim().toLowerCase())) c.memory.provider = ''
  else c.memory.provider = String(c.memory.provider || '').trim().toLowerCase()
  if (!['compressor', 'default', 'custom'].includes(String(c.context.engine || '').trim().toLowerCase())) c.context.engine = 'compressor'
  else c.context.engine = String(c.context.engine).trim().toLowerCase()
  bool(c.compression, 'enabled', true)
  numOr(c.compression, 'threshold', 0.85, 0.1, 0.99)
  numOr(c.compression, 'target_ratio', 0.5, 0.1, 0.95)
  int(c.compression, 'protect_last_n', 20, 0, 1000)
  if (!['project', 'strict'].includes(String(c.code_execution.mode || '').trim().toLowerCase())) c.code_execution.mode = 'project'
  else c.code_execution.mode = String(c.code_execution.mode).trim().toLowerCase()
  int(c.tool_output, 'max_bytes', 30000, 100, 10000000)
  int(c.tool_output, 'max_lines', 2000, 10, 1000000)
  int(c.tool_output, 'max_line_length', 2000, 10, 1000000)
  int(c, 'file_read_max_chars', 100000, 100, 10000000)
  bool(c.agent, 'tool_use_enforcement', true)
  int(c.agent, 'api_max_retries', 3, 0, 100)
  str(c.delegation, 'model'); str(c.delegation, 'provider')
  int(c.delegation, 'max_iterations', 50, 1, 1000)
  int(c.delegation, 'max_concurrent_children', 3, 1, 100)
  int(c.delegation, 'child_timeout_seconds', 300, 1, 86400)
  if (!REASONING_EFFORTS.includes(String(c.delegation.reasoning_effort || '').trim().toLowerCase())) c.delegation.reasoning_effort = ''
  else c.delegation.reasoning_effort = String(c.delegation.reasoning_effort || '').trim().toLowerCase()
  str(c.voice, 'record_key')
  const sttLocal = c.stt.local
  if (!['tiny','base','small','medium','large-v3'].includes(String(sttLocal.model || '').trim().toLowerCase())) sttLocal.model = 'base'
  else sttLocal.model = String(sttLocal.model).trim().toLowerCase()
  str(sttLocal, 'language')
  const sttEl = c.stt.elevenlabs
  if (!['scribe_v2','scribe_v1'].includes(String(sttEl.model_id || '').trim().toLowerCase())) sttEl.model_id = 'scribe_v2'
  else sttEl.model_id = String(sttEl.model_id).trim().toLowerCase()
  str(sttEl, 'language_code')
  bool(sttEl, 'tag_audio_events', true); bool(sttEl, 'diarize', false)
  if (!['edge','openai','elevenlabs'].includes(String(c.tts.provider || '').trim().toLowerCase())) c.tts.provider = 'edge'
  else c.tts.provider = String(c.tts.provider).trim().toLowerCase()
  str(c.tts.edge, 'voice'); str(c.tts.openai, 'model')
  if (!['alloy','echo','fable','onyx','nova','shimmer'].includes(String(c.tts.openai.voice || '').trim().toLowerCase())) c.tts.openai.voice = 'alloy'
  else c.tts.openai.voice = String(c.tts.openai.voice).trim().toLowerCase()
  str(c.tts.elevenlabs, 'voice_id'); str(c.tts.elevenlabs, 'model_id')
  const list = (k) => {
    const raw = c[k]
    const arr = Array.isArray(raw) ? raw : (typeof raw === 'string' ? raw.split(/[\n,]+/) : [])
    c[k] = [...new Set(arr.map(v => String(v ?? '').trim()).filter(Boolean))].slice(0, 500)
  }
  list('fallback_providers')
  list('toolsets')
  c.streaming = { enabled: true }
  if (isBanned(c.model)) delete c.model
  return c
}
function isRetryableStatus(st) { return [404,408,409,425,429].includes(st) || (st >= 300 && st <= 399) || (st >= 500 && st <= 599) }
const NO_GATEWAY = '尚未配置网关地址：请打开「设置 → 网关」，填写 Reformed 网关地址（和令牌）后保存并重连。'

const DEFAULT_CONFIG = {
  model: '',
  model_context_length: 0,
  agent: { reasoning_effort: '', service_tier: '', max_turns: 90, image_input_mode: 'auto', api_max_retries: 3, tool_use_enforcement: true },
  display: { personality: 'none', skin: '', show_reasoning: true },
  memory: { memory_enabled: true, user_profile_enabled: true, memory_char_limit: 2200, user_char_limit: 1375, provider: '' },
  context: { engine: 'compressor' },
  compression: { enabled: true, threshold: 0.85, target_ratio: 0.5, protect_last_n: 20 },
  stt: { enabled: false, local: { model: 'base', language: '' }, elevenlabs: { model_id: 'scribe_v2', language_code: '', tag_audio_events: true, diarize: false } },
  tts: { provider: 'edge', edge: { voice: '' }, openai: { model: '', voice: 'alloy' }, elevenlabs: { voice_id: '', model_id: '' } },
  terminal: { cwd: '' },
  code_execution: { mode: 'project' },
  tool_output: { max_bytes: 30000, max_lines: 2000, max_line_length: 2000 },
  file_read_max_chars: 100000,
  approvals: { mode: 'manual', timeout: 120, mcp_reload_confirm: true },
  command_allowlist: [],
  security: { redact_secrets: true, allow_private_urls: false },
  browser: { allow_private_urls: false, auto_local_for_private_urls: true, headless: false, user_agent: '' },
  checkpoints: { enabled: true, max_snapshots: 20 },
  delegation: { model: '', provider: '', max_iterations: 50, max_concurrent_children: 3, child_timeout_seconds: 300, reasoning_effort: '' },
  fallback_providers: [],
  toolsets: [],
  timezone: '',
  streaming: { enabled: true },
  notifications: { enabled: true, task_complete: true, error: true, sound: false },
  mcp_servers: {},
  voice: { max_recording_seconds: 120, record_key: '' }
}

// 消息平台目录：与官方桌面端 id/环境变量名对齐；仅保存凭证与开关，网关侧消费。
// required = 平台主凭证（configured 判定依据）；is_password 决定输入框掩码。
function messagingEnv(key, prompt, description, opts = {}) {
  return {
    key,
    prompt,
    description,
    required: opts.required === true,
    advanced: opts.advanced === true,
    is_password: opts.is_password === true,
    url: opts.url || null
  }
}
const MESSAGING_DOCS_BASE = 'https://hermes-agent.nousresearch.com/docs/messaging/'
const MESSAGING_PLATFORMS = [
  {
    id: 'telegram',
    name: 'Telegram',
    description: '通过 Telegram 机器人与 Hermes 对话。',
    docs_url: `${MESSAGING_DOCS_BASE}telegram`,
    env_vars: [
      messagingEnv('TELEGRAM_BOT_TOKEN', '机器人 Token', '从 @BotFather 获取的 Telegram 机器人 Token。', { required: true, is_password: true }),
      messagingEnv('TELEGRAM_ALLOWED_USERS', '允许的用户 ID', '允许使用机器人的 Telegram 用户 ID，逗号分隔；留空表示不限制。'),
      messagingEnv('TELEGRAM_PROXY', '代理 URL', '访问 Telegram API 时使用的 HTTP 代理地址。', { advanced: true })
    ]
  },
  {
    id: 'discord',
    name: 'Discord',
    description: '通过 Discord 机器人与 Hermes 对话。',
    docs_url: `${MESSAGING_DOCS_BASE}discord`,
    env_vars: [
      messagingEnv('DISCORD_BOT_TOKEN', '机器人 Token', '在 Discord 开发者门户创建的机器人 Token。', { required: true, is_password: true }),
      messagingEnv('DISCORD_ALLOWED_USERS', '允许的用户 ID', '允许使用机器人的 Discord 用户 ID，逗号分隔。'),
      messagingEnv('DISCORD_REPLY_TO_MODE', '回复方式', '回复消息的方式：first、all 或 off。', { advanced: true })
    ]
  },
  {
    id: 'slack',
    name: 'Slack',
    description: '通过 Slack 机器人与 Hermes 对话。',
    docs_url: `${MESSAGING_DOCS_BASE}slack`,
    env_vars: [
      messagingEnv('SLACK_BOT_TOKEN', 'Slack 机器人 Token', '以 xoxb- 开头的 Bot Token，用于调用 Slack Web API。', { required: true, is_password: true }),
      messagingEnv('SLACK_APP_TOKEN', 'Slack 应用 Token', '以 xapp- 开头的 App-level Token，Socket Mode 必需。', { required: true, is_password: true }),
      messagingEnv('SLACK_ALLOWED_USERS', '允许的用户 ID', '允许使用机器人的 Slack 用户 ID，逗号分隔。')
    ]
  },
  {
    id: 'mattermost',
    name: 'Mattermost',
    description: '连接自建的 Mattermost 服务器。',
    docs_url: `${MESSAGING_DOCS_BASE}mattermost`,
    env_vars: [
      messagingEnv('MATTERMOST_URL', '服务器 URL', 'Mattermost 服务器地址，例如 https://mattermost.example.com。', { required: true }),
      messagingEnv('MATTERMOST_TOKEN', '机器人 Token', 'Mattermost 机器人账号或个人访问 Token。', { required: true, is_password: true }),
      messagingEnv('MATTERMOST_ALLOWED_USERS', '允许的用户 ID', '允许使用机器人的 Mattermost 用户 ID，逗号分隔。')
    ]
  },
  {
    id: 'matrix',
    name: 'Matrix',
    description: '通过 Matrix homeserver 上的机器人账号收发消息。',
    docs_url: `${MESSAGING_DOCS_BASE}matrix`,
    env_vars: [
      messagingEnv('MATRIX_HOMESERVER', 'Homeserver URL', 'Matrix homeserver 地址，例如 https://matrix.org。', { required: true }),
      messagingEnv('MATRIX_ACCESS_TOKEN', '访问 Token', '机器人账号的 Matrix 访问 Token。', { required: true, is_password: true }),
      messagingEnv('MATRIX_USER_ID', '机器人用户 ID', '机器人账号的 Matrix 用户 ID，例如 @hermes:example.org。', { required: true }),
      messagingEnv('MATRIX_ALLOWED_USERS', '允许的 Matrix 用户 ID', '允许使用机器人的 Matrix 用户 ID，逗号分隔。')
    ]
  },
  {
    id: 'signal',
    name: 'Signal',
    description: '通过 signal-cli REST 桥接收发 Signal 消息。',
    docs_url: `${MESSAGING_DOCS_BASE}signal`,
    env_vars: [
      messagingEnv('SIGNAL_HTTP_URL', 'Signal 桥接 URL', '正在运行的 signal-cli REST 桥接地址，例如 http://127.0.0.1:8080。', { required: true }),
      messagingEnv('SIGNAL_ACCOUNT', '电话号码', '在 signal-cli 桥接中注册的电话号码。', { required: true }),
      messagingEnv('SIGNAL_ALLOWED_USERS', '允许的 Signal 用户', '允许使用机器人的 Signal 标识，逗号分隔。')
    ]
  },
  {
    id: 'whatsapp',
    name: 'WhatsApp',
    description: '通过 Hermes 自带的 WhatsApp 桥接收发消息。',
    docs_url: `${MESSAGING_DOCS_BASE}whatsapp`,
    env_vars: [
      messagingEnv('WHATSAPP_ENABLED', '启用 WhatsApp 桥接', '是否启用 WhatsApp 桥接（由平台开关自动设置）。', { advanced: true }),
      messagingEnv('WHATSAPP_MODE', '桥接模式', 'WhatsApp 桥接的运行模式。', { advanced: true }),
      messagingEnv('WHATSAPP_ALLOWED_USERS', '允许的 WhatsApp 用户', '允许使用机器人的 WhatsApp 用户标识，逗号分隔。')
    ]
  },
  {
    id: 'bluebubbles',
    name: 'BlueBubbles',
    description: '通过 Mac 上的 BlueBubbles Server 连接 iMessage。',
    docs_url: `${MESSAGING_DOCS_BASE}bluebubbles`,
    env_vars: [
      messagingEnv('BLUEBUBBLES_URL', '服务器 URL', 'BlueBubbles Server 的 API 地址。', { required: true }),
      messagingEnv('BLUEBUBBLES_PASSWORD', '服务器密码', 'BlueBubbles Server 的访问密码。', { required: true, is_password: true }),
      messagingEnv('BLUEBUBBLES_ALLOWED_USERS', '允许的用户', '允许使用机器人的 BlueBubbles 用户标识，逗号分隔。')
    ]
  },
  {
    id: 'homeassistant',
    name: 'Home Assistant',
    description: '连接 Home Assistant 以对话控制智能家居。',
    docs_url: `${MESSAGING_DOCS_BASE}homeassistant`,
    env_vars: [
      messagingEnv('HOMEASSISTANT_URL', 'Home Assistant URL', 'Home Assistant 地址，例如 http://homeassistant.local:8123。', { required: true }),
      messagingEnv('HOMEASSISTANT_TOKEN', '长期访问 Token', '在 Home Assistant 个人资料中创建的长期访问 Token。', { required: true, is_password: true })
    ]
  },
  {
    id: 'email',
    name: '邮件',
    description: '通过 IMAP/SMTP 邮箱收发消息。',
    docs_url: `${MESSAGING_DOCS_BASE}email`,
    env_vars: [
      messagingEnv('EMAIL_ADDRESS', '邮箱地址', '用于收发消息的专用邮箱地址。', { required: true }),
      messagingEnv('EMAIL_PASSWORD', '邮箱密码', '邮箱密码或应用专用密码。', { required: true, is_password: true }),
      messagingEnv('EMAIL_IMAP_HOST', 'IMAP 服务器', '接收邮件使用的 IMAP 服务器地址。', { required: true }),
      messagingEnv('EMAIL_SMTP_HOST', 'SMTP 服务器', '发送邮件使用的 SMTP 服务器地址。', { required: true }),
      messagingEnv('EMAIL_ALLOWED_USERS', '允许的发件人', '允许使用机器人的邮箱地址，逗号分隔。')
    ]
  },
  {
    id: 'sms',
    name: '短信',
    description: '通过 Twilio 收发短信。',
    docs_url: `${MESSAGING_DOCS_BASE}sms`,
    env_vars: [
      messagingEnv('TWILIO_ACCOUNT_SID', 'Twilio Account SID', 'Twilio 控制台中的 Account SID。', { required: true }),
      messagingEnv('TWILIO_AUTH_TOKEN', 'Twilio Auth Token', 'Twilio 控制台中的 Auth Token。', { required: true, is_password: true }),
      messagingEnv('TWILIO_PHONE_NUMBER', 'Twilio 电话号码', '用于收发短信的 Twilio 电话号码。', { required: true }),
      messagingEnv('SMS_ALLOWED_USERS', '允许的用户', '允许使用机器人的手机号码，逗号分隔。')
    ]
  },
  {
    id: 'dingtalk',
    name: '钉钉',
    description: '通过钉钉机器人与 Hermes 对话。',
    docs_url: `${MESSAGING_DOCS_BASE}dingtalk`,
    env_vars: [
      messagingEnv('DINGTALK_CLIENT_ID', 'Client ID', '钉钉应用开发者控制台中的 Client ID（App key）。', { required: true }),
      messagingEnv('DINGTALK_CLIENT_SECRET', 'Client Secret', '钉钉应用开发者控制台中的 Client Secret。', { required: true, is_password: true }),
      messagingEnv('DINGTALK_ALLOWED_USERS', '允许的用户', '允许使用机器人的钉钉用户 ID，逗号分隔。')
    ]
  },
  {
    id: 'feishu',
    name: '飞书',
    description: '通过飞书 / Lark 机器人收发消息。',
    docs_url: `${MESSAGING_DOCS_BASE}feishu`,
    env_vars: [
      messagingEnv('FEISHU_APP_ID', 'App ID', '飞书 / Lark 开发者后台的应用 App ID。', { required: true }),
      messagingEnv('FEISHU_APP_SECRET', 'App Secret', '飞书 / Lark 开发者后台的应用 App Secret。', { required: true, is_password: true }),
      messagingEnv('FEISHU_ENCRYPT_KEY', '事件加密密钥', '飞书事件订阅的 Encrypt Key（开启加密时填写）。', { advanced: true, is_password: true }),
      messagingEnv('FEISHU_ALLOWED_USERS', '允许的用户', '允许使用机器人的飞书用户 ID，逗号分隔。')
    ]
  },
  {
    id: 'wecom',
    name: '企业微信（机器人）',
    description: '通过企业微信群机器人发送消息（仅支持发送）。',
    docs_url: `${MESSAGING_DOCS_BASE}wecom`,
    env_vars: [
      messagingEnv('WECOM_BOT_ID', '机器人 Webhook Key', '企业微信群机器人 webhook 地址中的 key。', { required: true, is_password: true })
    ]
  },
  {
    id: 'wecom_callback',
    name: '企业微信（应用）',
    description: '通过企业微信自建应用双向收发消息。',
    docs_url: `${MESSAGING_DOCS_BASE}wecom-callback`,
    env_vars: [
      messagingEnv('WECOM_CORP_ID', '企业 ID', '企业微信管理后台的企业 Corp ID。', { required: true }),
      messagingEnv('WECOM_SECRET', '应用 Secret', '企业微信自建应用的 Secret。', { required: true, is_password: true }),
      messagingEnv('WECOM_AGENT_ID', '应用 Agent ID', '企业微信自建应用的 Agent ID。', { required: true }),
      messagingEnv('WECOM_AES_KEY', '回调 AES Key', '企业微信回调配置中的 EncodingAESKey。', { required: true, is_password: true }),
      messagingEnv('WECOM_TOKEN', '回调 Token', '企业微信回调配置中的 Token。', { required: true, is_password: true })
    ]
  },
  {
    id: 'weixin',
    name: '微信公众号',
    description: '通过微信公众号收发消息。',
    docs_url: `${MESSAGING_DOCS_BASE}weixin`,
    env_vars: [
      messagingEnv('WEIXIN_APP_ID', 'AppID', '微信公众平台中的公众号 AppID。', { required: true }),
      messagingEnv('WEIXIN_TOKEN', 'Token', '微信公众平台消息回调配置中的 Token。', { required: true, is_password: true }),
      messagingEnv('WEIXIN_ALLOWED_USERS', '允许的用户', '允许使用机器人的微信用户 OpenID，逗号分隔。')
    ]
  },
  {
    id: 'qqbot',
    name: 'QQ 机器人',
    description: '通过 QQ 开放平台的机器人与 Hermes 对话。',
    docs_url: `${MESSAGING_DOCS_BASE}qqbot`,
    env_vars: [
      messagingEnv('QQBOT_APP_ID', 'App ID', 'QQ 开放平台（q.qq.com）应用的 App ID。', { required: true }),
      messagingEnv('QQBOT_CLIENT_SECRET', 'Client Secret', 'QQ 开放平台应用的 Client Secret。', { required: true, is_password: true }),
      messagingEnv('QQBOT_ALLOWED_USERS', '允许的用户', '允许使用机器人的 QQ 用户标识，逗号分隔。')
    ]
  },
  {
    id: 'yuanbao',
    name: '元宝',
    description: '接入元宝应用与 Hermes 对话。',
    docs_url: `${MESSAGING_DOCS_BASE}yuanbao`,
    env_vars: [
      messagingEnv('YUANBAO_APP_ID', 'App ID', '元宝应用的 App ID。', { required: true }),
      messagingEnv('YUANBAO_APP_SECRET', 'App Secret', '元宝应用的 App Secret。', { required: true, is_password: true })
    ]
  },
  {
    id: 'api_server',
    name: 'API 服务器',
    description: '将 Hermes 开放为 OpenAI 兼容 API 服务。',
    docs_url: `${MESSAGING_DOCS_BASE}api-server`,
    env_vars: [
      messagingEnv('API_SERVER_KEY', 'API 密钥', '客户端调用 API 服务器时使用的认证密钥。', { required: true, is_password: true }),
      messagingEnv('API_SERVER_HOST', '监听地址', 'API 服务器监听的地址，例如 127.0.0.1。'),
      messagingEnv('API_SERVER_PORT', '监听端口', 'API 服务器监听的端口，例如 8000。', { advanced: true })
    ]
  },
  {
    id: 'webhook',
    name: 'Webhook',
    description: '接收其他工具或自定义应用发送的 HTTP Webhook 请求。',
    docs_url: `${MESSAGING_DOCS_BASE}webhook`,
    env_vars: [
      messagingEnv('WEBHOOK_SECRET', '签名密钥', '用于校验 Webhook 请求签名的共享密钥。', { required: true, is_password: true }),
      messagingEnv('WEBHOOK_PORT', '监听端口', 'Webhook 服务器监听的端口。', { advanced: true })
    ]
  }
]
const MESSAGING_IDS = new Set(MESSAGING_PLATFORMS.map(p => p.id))
function findMessagingPlatform(id) {
  return MESSAGING_PLATFORMS.find(p => p.id === id) || null
}
// 只回显掩码：所有已保存值统一显示掩码，绝不把明文返回给渲染层。
// 长度 > 8 显示 ••••+末 4 位；长度 <= 8 全掩码，避免短凭据泄露大半内容。
function redactMessagingValue(value) {
  const text = typeof value === 'string' ? value : ''
  if (!text) return null
  if (text.length <= 8) return '••••••••'
  return `••••${text.slice(-4)}`
}
function sanitizeMessagingState(raw) {
  const out = {}
  if (!isRecord(raw)) return out
  for (const platform of MESSAGING_PLATFORMS) {
    const entry = raw[platform.id]
    if (!isRecord(entry)) continue
    out[platform.id] = {
      enabled: entry.enabled === true,
      updated_at: typeof entry.updated_at === 'string' && entry.updated_at ? entry.updated_at : null
    }
  }
  return out
}

// 与 src/app/settings/constants.ts 的 SECTIONS 键对齐的 schema（点分键）。
const CONFIG_SCHEMA = {
  fields: {
    model: { category: 'model', type: 'string', description: '当前默认模型（在聊天输入框的模型下拉框里切换）' },
    model_context_length: { category: 'model', type: 'number', description: '上下文上限（tokens，0 = 不限）：超限时发送前丢弃最早的历史消息' },
    fallback_providers: { category: 'model', type: 'list', description: '备用「服务商:模型」（当前网关模式按内置模型链自动回退，此项仅保存）' },
    'display.personality': { category: 'chat', type: 'string', description: '默认助手风格（注入每轮系统提示；none = 不注入）' },
    'display.skin': { category: 'appearance', type: 'string', description: '桌面皮肤/主题名称（仅保存；明暗与主题标在外观页即时切换）' },
    timezone: { category: 'chat', type: 'string', description: '时区（IANA 名，如 Asia/Shanghai）：消息时间按此时区显示，当前时间也注入系统提示；留空用系统时区' },
    'display.show_reasoning': { category: 'chat', type: 'boolean', description: '显示推理过程（关：不推送也不保存推理内容）' },
    'agent.image_input_mode': {
      category: 'chat',
      type: 'select',
      options: ['auto', 'native', 'text'],
      description: '图片附件发送方式：native 原图发送，text 只发文件名，auto 原图被网关拒绝时自动改文本重试'
    },
    'terminal.cwd': { category: 'workspace', type: 'string', description: '默认工作目录' },
    'code_execution.mode': { category: 'workspace', type: 'select', options: ['project', 'strict'], description: '代码执行限定在当前项目的严格程度（网关模式仅保存）' },
    file_read_max_chars: { category: 'workspace', type: 'number', description: '单次文件读取上限字符数（网关模式仅保存）' },
    'approvals.mode': {
      category: 'safety',
      type: 'select',
      options: ['manual', 'smart', 'yolo'],
      description: '审批模式：manual 所有工具/命令先询问；smart 安全操作自动执行、风险操作询问；yolo 常规自动批准但灾难性命令仍拒绝'
    },
    'approvals.timeout': { category: 'safety', type: 'number', description: '审批询问超时时间（秒）' },
    'approvals.mcp_reload_confirm': { category: 'safety', type: 'boolean', description: '重载 MCP 前要求确认' },
    command_allowlist: { category: 'safety', type: 'list', description: '命令白名单：逗号分隔，白名单内的命令无需询问（同时写入系统提示的审批策略）' },
    'security.redact_secrets': { category: 'safety', type: 'boolean', description: '在保存的会话消息与日志中隐藏明显密钥（sk-...、Bearer ... 等）' },
    'security.allow_private_urls': { category: 'safety', type: 'boolean', description: '允许访问私有/本地 URL（写入系统提示策略）' },
    'browser.allow_private_urls': { category: 'browser', type: 'boolean', description: '浏览器允许访问私有/本地 URL（写入系统提示策略）' },
    'browser.auto_local_for_private_urls': { category: 'browser', type: 'boolean', description: '私有 URL 自动使用本地浏览器（写入系统提示策略）' },
    'browser.headless': { category: 'browser', type: 'boolean', description: '无头浏览器模式（写入系统提示的浏览器策略；网关模式不启动浏览器）' },
    'browser.user_agent': { category: 'browser', type: 'string', description: '浏览器 User-Agent（写入系统提示的浏览器策略；留空用默认）' },
    'checkpoints.enabled': { category: 'safety', type: 'boolean', description: '编辑文件前创建可回滚快照（网关模式仅保存）' },
    'memory.memory_enabled': { category: 'memory', type: 'boolean', description: '启用记忆（把其他会话标题注入系统提示做跨会话回忆）' },
    'memory.user_profile_enabled': { category: 'memory', type: 'boolean', description: '启用用户档案（把默认档案的 SOUL 注入系统提示）' },
    'memory.memory_char_limit': { category: 'memory', type: 'number', description: '跨会话记忆注入系统提示的总字符上限（真正截断注入文本）' },
    'memory.user_char_limit': { category: 'memory', type: 'number', description: '用户画像（SOUL）注入系统提示的字符上限（真正截断注入文本）' },
    'memory.provider': { category: 'memory', type: 'select', options: ['', 'builtin', 'honcho'], description: '记忆服务商（网关模式仅保存）' },
    'context.engine': { category: 'memory', type: 'select', options: ['compressor', 'default', 'custom'], description: '长对话上下文管理策略（网关模式用上下文上限截断，不执行摘要压缩）' },
    'compression.enabled': { category: 'memory', type: 'boolean', description: '自动压缩开关：开启时按 compression.threshold 提前裁剪发送前历史（不做摘要压缩）' },
    'compression.threshold': { category: 'memory', type: 'number', description: '触发裁剪的上下文占比（配合上下文窗口 token 上限生效）' },
    'compression.target_ratio': { category: 'memory', type: 'number', description: '压缩后的目标占比（网关模式仅保存；实际按阈值裁剪历史）' },
    'compression.protect_last_n': { category: 'memory', type: 'number', description: '裁剪时保留的最近消息条数（真正生效）' },
    'stt.enabled': { category: 'voice', type: 'boolean', description: '语音转文字（网关模式仅保存开关）' },
    'stt.local.model': { category: 'voice', type: 'select', options: ['tiny', 'base', 'small', 'medium', 'large-v3'], description: '本地转写模型（网关模式仅保存）' },
    'stt.local.language': { category: 'voice', type: 'string', description: '本地转写语言（网关模式仅保存）' },
    'stt.elevenlabs.model_id': { category: 'voice', type: 'select', options: ['scribe_v2', 'scribe_v1'], description: 'ElevenLabs 转写模型（网关模式仅保存）' },
    'stt.elevenlabs.language_code': { category: 'voice', type: 'string', description: 'ElevenLabs 转写语言代码（网关模式仅保存）' },
    'stt.elevenlabs.tag_audio_events': { category: 'voice', type: 'boolean', description: '标记音频事件（网关模式仅保存）' },
    'stt.elevenlabs.diarize': { category: 'voice', type: 'boolean', description: '说话人分离（网关模式仅保存）' },
    'tts.provider': { category: 'voice', type: 'select', options: ['edge', 'openai', 'elevenlabs'], description: '文字转语音服务商（网关模式仅保存）' },
    'tts.edge.voice': { category: 'voice', type: 'string', description: 'Edge 语音名称（网关模式仅保存）' },
    'tts.openai.model': { category: 'voice', type: 'string', description: 'OpenAI 语音模型（网关模式仅保存）' },
    'tts.openai.voice': { category: 'voice', type: 'select', options: ['alloy', 'echo', 'fable', 'onyx', 'nova', 'shimmer'], description: 'OpenAI 语音（网关模式仅保存）' },
    'tts.elevenlabs.voice_id': { category: 'voice', type: 'string', description: 'ElevenLabs 语音 ID（网关模式仅保存）' },
    'tts.elevenlabs.model_id': { category: 'voice', type: 'string', description: 'ElevenLabs 语音模型（网关模式仅保存）' },
    'voice.record_key': { category: 'voice', type: 'string', description: '语音听写快捷键（网关模式仅保存）' },
    'voice.max_recording_seconds': { category: 'voice', type: 'number', description: '最长录音时长（秒）' },
    toolsets: { category: 'advanced', type: 'list', description: '启用的工具集名称（可在技能页开关，网关模式仅保存）' },
    'tool_output.max_bytes': { category: 'advanced', type: 'number', description: '终端输出上限字节数（网关模式仅保存）' },
    'tool_output.max_lines': { category: 'advanced', type: 'number', description: '文件分页上限行数（网关模式仅保存）' },
    'tool_output.max_line_length': { category: 'advanced', type: 'number', description: '单行长度上限（网关模式仅保存）' },
    'checkpoints.max_snapshots': { category: 'advanced', type: 'number', description: '检查点保留上限（网关模式仅保存）' },
    'agent.max_turns': { category: 'advanced', type: 'number', description: '单轮最大步数（随请求 max_turns 发给网关）' },
    'agent.reasoning_effort': { category: 'advanced', type: 'select', options: ['', 'none', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max', 'ultra-max'], description: '推理强度（随请求 reasoning_effort 发给网关；超高=展示别名，实际发送 max；none 表示关闭思考）' },
    'agent.api_max_retries': { category: 'advanced', type: 'number', description: 'API 重试次数（网关模式仅保存；实际由内置 fallback 链接管）' },
    'agent.service_tier': { category: 'advanced', type: 'string', description: '服务档位（随请求 service_tier 发给网关，留空不发）' },
    'agent.tool_use_enforcement': { category: 'advanced', type: 'boolean', description: '强制使用工具（写入系统提示提示模型优先调用工具）' },
    'delegation.model': { category: 'advanced', type: 'string', description: '子智能体模型（网关模式仅保存，不执行子智能体）' },
    'delegation.provider': { category: 'advanced', type: 'string', description: '子智能体服务商（网关模式仅保存）' },
    'delegation.max_iterations': { category: 'advanced', type: 'number', description: '子智能体轮次上限（网关模式仅保存）' },
    'delegation.max_concurrent_children': { category: 'advanced', type: 'number', description: '并行子智能体数（网关模式仅保存）' },
    'delegation.child_timeout_seconds': { category: 'advanced', type: 'number', description: '子智能体超时秒数（网关模式仅保存）' },
    'delegation.reasoning_effort': { category: 'advanced', type: 'select', options: ['', 'none', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max', 'ultra-max'], description: '子智能体推理强度（网关模式仅保存）' },
    'notifications.enabled': { category: 'notifications', type: 'boolean', description: '桌面通知总开关' },
    'notifications.task_complete': { category: 'notifications', type: 'boolean', description: '回复完成时通知' },
    'notifications.error': { category: 'notifications', type: 'boolean', description: '出错时通知' },
    'notifications.sound': { category: 'notifications', type: 'boolean', description: '通知提示音' }
  },
  category_order: ['notifications', 'model', 'chat', 'appearance', 'workspace', 'safety', 'browser', 'web', 'memory', 'voice', 'advanced']
}

const SLASH_CATALOG = [
  ['/new', '开始新对话'],
  ['/branch', '把当前对话分支成新对话'],
  ['/help', '显示斜杠命令'],
  ['/status', '显示当前会话状态'],
  ['/title', '重命名当前会话'],
  ['/undo', '撤销最后一轮问答'],
  ['/usage', '显示本会话用量与缓存命中'],
  ['/cache', '显示提示缓存命中率'],
  ['/skin', '切换主题']
]

function nowSec() {
  return Math.floor(Date.now() / 1000)
}

function cachedTokensOf(usage) {
  if (!usage || typeof usage !== 'object') return 0
  const vals = [usage.prompt_tokens_details?.cached_tokens, usage.cached_tokens,
    usage.prompt_cache_hit_tokens, usage.cache_read_input_tokens,
    usage.input_tokens_details?.cached_tokens].filter(v => typeof v === 'number' && Number.isFinite(v) && v > 0)
  return vals.length ? Math.floor(Math.max(...vals)) : 0
}
function hitRate(cached, input) {
  const denom = Math.max(input, cached); if (!denom) return 0; const r = Math.floor((cached / denom) * 1000) / 10; return cached >= denom ? 100 : Math.min(99.9, r)
}
function num(v) { return typeof v === 'number' && Number.isFinite(v) && v > 0 ? Math.floor(v) : 0 }
function ts(v) { const n = num(v); return n > 0 && n < 4102444800 ? n : 0 }
function usageNumbers(usage) {
  if (!usage || typeof usage !== 'object') return { input: 0, output: 0, cached: 0, reasoning: 0 }
  const cached = cachedTokensOf(usage)
  let input = num(usage.prompt_tokens) || num(usage.input_tokens)
  // Anthropic 形：input_tokens 不含 cache_read，分母须相加
  if (!num(usage.prompt_tokens) && (num(usage.cache_read_input_tokens) || num(usage.cache_creation_input_tokens))) input += cached + num(usage.cache_creation_input_tokens)
  if (!input) return { input: 0, output: num(usage.completion_tokens) || num(usage.output_tokens), cached: 0, reasoning: num(usage.completion_tokens_details?.reasoning_tokens) || num(usage.reasoning_tokens) }
  if (input > 0 && cached > input) return { input, output: num(usage.completion_tokens) || num(usage.output_tokens), cached: input, reasoning: num(usage.completion_tokens_details?.reasoning_tokens) || num(usage.reasoning_tokens) }
  return { input, output: num(usage.completion_tokens) || num(usage.output_tokens), cached,
    reasoning: num(usage.completion_tokens_details?.reasoning_tokens) || num(usage.reasoning_tokens) }
}
function uid(prefix) {
  return `${prefix}-${Date.now().toString(36)}-${crypto.randomBytes(4).toString('hex')}`
}

function isRecord(v) {
  return Boolean(v) && typeof v === 'object' && !Array.isArray(v)
}

function deepMerge(base, extra) {
  const out = { ...base }
  for (const [k, v] of Object.entries(extra || {})) {
    if (k === '__proto__' || k === 'constructor' || k === 'prototype') continue
    out[k] = isRecord(v) && isRecord(out[k]) ? deepMerge(out[k], v) : v
  }
  return out
}

// 网关地址规范化：接受 http://host:port、.../v1、带路径前缀；返回 OpenAI 基址（…/v1）。
function gatewayV1Base(rawUrl) {
  const value = String(rawUrl || '').trim()
  if (!value) return ''
  let parsed
  try {
    parsed = new URL(value)
  } catch {
    return ''
  }
  if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') return ''
  parsed.hash = ''
  parsed.search = ''
  let p = parsed.pathname.replace(/\/+$/, '')
  if (!/\/v1$/.test(p)) p += '/v1'
  parsed.pathname = p
  return parsed.toString().replace(/\/+$/, '')
}

// 网关地址进日志/界面前剥掉 userinfo 与 query（可能带凭据）。
function redactUrl(rawUrl) {
  try {
    const u = new URL(String(rawUrl || ''))
    u.username = ''
    u.password = ''
    u.search = ''
    u.hash = ''
    return u.toString().replace(/\/$/, '')
  } catch {
    return String(rawUrl || '').split('?')[0]
  }
}

function httpRequestJson(url, { method = 'GET', headers = {}, body, timeoutMs = 15000, signal } = {}) {
  return new Promise((resolve, reject) => {
    const parsed = new URL(url)
    const client = parsed.protocol === 'https:' ? https : http
    const payload = body === undefined ? undefined : Buffer.from(JSON.stringify(body))
    const req = client.request(
      parsed,
      {
        method,
        headers: {
          Accept: 'application/json',
          ...(payload ? { 'Content-Type': 'application/json', 'Content-Length': payload.length } : {}),
          ...headers
        },
        signal
      },
      res => {
        const chunks = []
        res.on('data', c => chunks.push(c))
        res.on('end', () => {
          const text = Buffer.concat(chunks).toString('utf8')
          let json = null
          try {
            json = text ? JSON.parse(text) : null
          } catch {
            /* 非 JSON 时 json 保持 null */
          }
          resolve({ status: res.statusCode || 0, headers: res.headers, text, json })
        })
      }
    )
    req.on('error', reject)
    if (timeoutMs > 0) {
      req.setTimeout(timeoutMs, () => req.destroy(new Error(`请求网关超时（${timeoutMs}ms）`)))
    }
    if (payload) req.write(payload)
    req.end()
  })
}

// ---------- WebSocket（RFC 6455 服务端最小实现，无第三方依赖） ----------
const WS_GUID = '258EAFA5-E914-47DA-95CA-C5AB0DC85B11'

function wsAcceptKey(key) {
  return crypto.createHash('sha1').update(key + WS_GUID).digest('base64')
}

function wsEncodeFrame(opcode, payload) {
  const data = Buffer.isBuffer(payload) ? payload : Buffer.from(String(payload))
  const len = data.length
  let header
  if (len < 126) {
    header = Buffer.from([0x80 | opcode, len])
  } else if (len < 65536) {
    header = Buffer.alloc(4)
    header[0] = 0x80 | opcode
    header[1] = 126
    header.writeUInt16BE(len, 2)
  } else {
    header = Buffer.alloc(10)
    header[0] = 0x80 | opcode
    header[1] = 127
    header.writeBigUInt64BE(BigInt(len), 2)
  }
  return Buffer.concat([header, data])
}

// 解析客户端帧（必须带掩码）；返回 {frames:[{opcode,payload}], rest}
function wsDecodeFrames(buffer) {
  const frames = []
  let offset = 0
  while (buffer.length - offset >= 2) {
    const b0 = buffer[offset]
    const b1 = buffer[offset + 1]
    const opcode = b0 & 0x0f
    const masked = (b1 & 0x80) !== 0
    let len = b1 & 0x7f
    let pos = offset + 2
    if (len === 126) {
      if (buffer.length - pos < 2) break
      len = buffer.readUInt16BE(pos)
      pos += 2
    } else if (len === 127) {
      if (buffer.length - pos < 8) break
      len = Number(buffer.readBigUInt64BE(pos))
      pos += 8
    }
    let mask = null
    if (masked) {
      if (buffer.length - pos < 4) break
      mask = buffer.subarray(pos, pos + 4)
      pos += 4
    }
    if (buffer.length - pos < len) break
    const payload = Buffer.from(buffer.subarray(pos, pos + len))
    if (mask) {
      for (let i = 0; i < payload.length; i += 1) payload[i] ^= mask[i % 4]
    }
    frames.push({ fin: (b0 & 0x80) !== 0, opcode, payload })
    offset = pos + len
  }
  return { frames, rest: buffer.subarray(offset) }
}

class WsClient {
  constructor(socket, onMessage, onClose) {
    this.socket = socket
    this.onMessage = onMessage
    this.onClose = onClose
    this.buffer = Buffer.alloc(0)
    this.fragments = []
    this.closed = false
    socket.on('data', chunk => this.feed(chunk))
    socket.on('close', () => this.emitClose())
    socket.on('error', () => this.emitClose())
  }

  emitClose() {
    if (this.closed) return
    this.closed = true
    this.onClose(this)
  }

  feed(chunk) {
    this.buffer = Buffer.concat([this.buffer, chunk])
    const { frames, rest } = wsDecodeFrames(this.buffer)
    this.buffer = Buffer.from(rest)
    for (const frame of frames) {
      if (frame.opcode === 0x8) {
        this.sendFrame(0x8, Buffer.alloc(0))
        this.socket.end()
        this.emitClose()
      } else if (frame.opcode === 0x9) {
        this.sendFrame(0xa, frame.payload)
      } else if (frame.opcode === 0x1 || frame.opcode === 0x0) {
        this.fragments.push(frame.payload)
        if (frame.fin) {
          const text = Buffer.concat(this.fragments).toString('utf8')
          this.fragments = []
          this.onMessage(this, text)
        }
      }
    }
  }

  sendFrame(opcode, payload) {
    if (this.closed || this.socket.destroyed) return
    try {
      this.socket.write(wsEncodeFrame(opcode, payload))
    } catch {
      this.emitClose()
    }
  }

  sendJson(value) {
    this.sendFrame(0x1, JSON.stringify(value))
  }

  close() {
    this.sendFrame(0x8, Buffer.alloc(0))
    this.socket.end()
    this.emitClose()
  }
}

function sanitizeCron(input) {
  const str = v => (typeof v === 'string' ? v : null)
  const sched = isRecord(input.schedule) ? (typeof input.schedule.expr === 'string' ? input.schedule.expr : '') : (typeof input.schedule === 'string' ? input.schedule : '')
  return {
    id: typeof input.id === 'string' && input.id ? input.id : uid('cron'),
    name: str(input.name), prompt: str(input.prompt), deliver: str(input.deliver),
    enabled: input.enabled === undefined ? true : (input.enabled === true || input.enabled === 'true'),
    state: (input.enabled === undefined || input.enabled === true || input.enabled === 'true') ? (['scheduled','running','error'].includes(input.state) ? input.state : 'scheduled') : 'paused',
    schedule: { kind: 'cron', expr: sched, display: sched },
    schedule_display: sched, script: str(input.script),
    last_run_at: num(input.last_run_at) || null, next_run_at: num(input.next_run_at) || null,
    last_error: str(input.last_error)
  }
}
// ---------- 适配器 ----------
function createReformedAdapter(options = {}) {
  const dataDir = options.dataDir || path.join(process.cwd(), '.reformed-adapter')
  const getGatewayConfig = options.getGatewayConfig || (() => ({ url: '', token: '' }))
  // env 密钥加密落盘：主进程注入 safeStorage codec（Windows DPAPI）；
  // 无注入时（测试/独立运行）用 AES-256-GCM + dataDir/.env-key（0600）。
  // state.json 里绝不存明文；旧版明文读入后立即迁移重写为密文。
  const secretCodec = options.secretCodec || createFileKeyCodec(dataDir)
  let envNeedsMigration = false
  function createFileKeyCodec(dir) {
    const keyPath = path.join(dir, '.env-key')
    const loadKey = create => {
      try {
        const key = Buffer.from(fs.readFileSync(keyPath, 'utf8').trim(), 'base64')
        if (key.length === 32) return key
      } catch { /* 不存在/损坏 */ }
      if (!create) return null
      const key = crypto.randomBytes(32)
      fs.mkdirSync(dir, { recursive: true })
      fs.writeFileSync(keyPath, key.toString('base64'), { mode: 0o600 })
      return key
    }
    return {
      encrypt(plain) {
        const iv = crypto.randomBytes(12)
        const cipher = crypto.createCipheriv('aes-256-gcm', loadKey(true), iv)
        const data = Buffer.concat([cipher.update(String(plain), 'utf8'), cipher.final()])
        return { enc: 'aes-256-gcm-v1', iv: iv.toString('base64'), tag: cipher.getAuthTag().toString('base64'), data: data.toString('base64') }
      },
      decrypt(record) {
        if (!isRecord(record) || record.enc !== 'aes-256-gcm-v1') return null
        const key = loadKey(false)
        if (!key) return null
        try {
          const decipher = crypto.createDecipheriv('aes-256-gcm', key, Buffer.from(String(record.iv || ''), 'base64'))
          decipher.setAuthTag(Buffer.from(String(record.tag || ''), 'base64'))
          return Buffer.concat([decipher.update(Buffer.from(String(record.data || ''), 'base64')), decipher.final()]).toString('utf8')
        } catch { return null }
      }
    }
  }
  function decodeStoredEnv(raw) {
    const out = {}
    if (!isRecord(raw)) return out
    for (const [k, v] of Object.entries(raw)) {
      if (!k || ['__proto__','constructor','prototype'].includes(k)) continue
      if (typeof v === 'string') { out[k] = v; if (v) envNeedsMigration = true }
      else if (isRecord(v) && typeof v.enc === 'string') {
        let plain = null
        try { plain = secretCodec.decrypt(v) } catch { plain = null }
        if (typeof plain === 'string') out[k] = plain
        // 解不开（换机/密钥丢失）直接丢弃，绝不把密文当明文用。
      }
    }
    return out
  }
  function encodeEnvForDisk(env) {
    const out = {}
    for (const [k, v] of Object.entries(env || {})) {
      out[k] = v ? secretCodec.encrypt(String(v)) : ''
    }
    return out
  }
  const log = options.log || (() => {})
  const version = options.version || '0.2.3'
  const statePath = path.join(dataDir, 'state.json')
  const localToken = crypto.randomBytes(24).toString('base64url')
  const logLines = []
  const wsClients = new Set()
  const inflight = new Map() // sessionId -> AbortController
  const pendingImages = new Map() // sessionId -> [{name, dataUrl}]，image.attach 暂存、下一轮发送时消费
  let server = null
  let port = 0
  let modelsCache = { at: 0, key: '', models: [] }
  let probeCache = { at: 0, key: '', ok: false, error: '' }

  const state = loadState()
  if (state.config.model && !isBanned(state.config.model) && !state.model) state.model = state.config.model
  else if (state.model) state.config.model = state.model

  function defaultState() {
    return {
      model: '',
      config: structuredClone(DEFAULT_CONFIG),
      env: {},
      messaging: {},
      sessions: [],
      cronJobs: [],
      auxiliaryModels: {},
      customModels: [],
      favorites: [],
      moa: { preset: '' },
      skills: [],
      toolsetState: {},
      cacheStats: { input: 0, cached: 0, requests: 0 },
      profiles: [
        { name: 'default', is_default: true, model: null, provider: null, skill_count: 0, has_env: false, soul: '' }
      ]
    }
  }

  function sanitizeSkills(raw) {
    const out = []
    const seen = new Set()
    for (const item of Array.isArray(raw) ? raw : []) {
      if (!isRecord(item)) continue
      const name = typeof item.name === 'string' ? item.name.trim().slice(0, 128) : ''
      if (!name || seen.has(name)) continue
      seen.add(name)
      out.push({
        name,
        description: typeof item.description === 'string' ? item.description.trim().slice(0, 500) : '',
        category: typeof item.category === 'string' && item.category.trim() ? item.category.trim().slice(0, 64) : 'other',
        enabled: item.enabled !== false
      })
    }
    return out
  }

  function sanitizeToolsetState(raw) {
    if (!isRecord(raw)) return {}
    const out = {}
    for (const [name, value] of Object.entries(raw)) {
      if (!/^[A-Za-z0-9_-]{1,64}$/.test(name)) continue
      if (typeof value === 'boolean') out[name] = value
      else if (isRecord(value) && typeof value.enabled === 'boolean') out[name] = value.enabled
    }
    return out
  }

  function configRedacts() {
    return state.config?.security?.redact_secrets !== false
  }
  function maybeRedact(text) {
    return configRedacts() ? redactSecretsText(text) : text
  }
  function redactSessionInPlace(session) {
    if (!session) return
    if (typeof session.title === 'string' && session.title) session.title = redactSecretsText(session.title)
    for (const m of Array.isArray(session.messages) ? session.messages : []) {
      if (typeof m.content === 'string') m.content = redactSecretsText(m.content)
      if (typeof m.reasoning_content === 'string') m.reasoning_content = redactSecretsText(m.reasoning_content)
    }
  }
  function skillInfo(s) {
    return { name: s.name, description: s.description || '', category: s.category || 'other', enabled: s.enabled !== false }
  }
  function mergeSkills(list) {
    const incoming = sanitizeSkills(list)
    let added = 0
    let updated = 0
    const byName = new Map(state.skills.map(s => [s.name, s]))
    for (const skill of incoming) {
      const existing = byName.get(skill.name)
      if (existing) {
        existing.description = skill.description
        existing.category = skill.category
        updated += 1
      } else {
        state.skills.push(skill)
        byName.set(skill.name, skill)
        added += 1
      }
    }
    if (added || updated) {
      state.skills.sort((a, b) => a.category.localeCompare(b.category) || a.name.localeCompare(b.name))
      const defaultProfile = state.profiles.find(p => p.is_default)
      if (defaultProfile) defaultProfile.skill_count = state.skills.length
    }
    return { added, updated }
  }
  const TOOLSET_ENV_REQUIREMENTS = {
    vision: ['OPENROUTER_API_KEY'],
    image_gen: ['FAL_KEY']
  }
  function toolsetInfo(entry) {
    const enabled = state.toolsetState?.[entry.name] !== false
    const required = TOOLSET_ENV_REQUIREMENTS[entry.name] || []
    const configured = required.every(key => typeof state.env[key] === 'string' && state.env[key].trim())
    return { name: entry.name, label: entry.label, description: entry.description, tools: entry.tools.slice(), enabled, configured }
  }
  function toolsetList() {
    return TOOLSET_CATALOG.map(toolsetInfo)
  }
  function syncToolsetsToConfig() {
    state.config.toolsets = TOOLSET_CATALOG.filter(entry => state.toolsetState?.[entry.name] !== false).map(entry => entry.name)
  }

  function loadState() {
    try {
      const parsed = JSON.parse(fs.readFileSync(statePath, 'utf8'))
      const base = defaultState()
      return {
        model: typeof parsed.model === 'string' && !isBanned(parsed.model) ? parsed.model.trim() : '',
        config: sanitizeConfig(deepMerge(base.config, isRecord(parsed.config) ? parsed.config : {})),
        env: decodeStoredEnv(parsed.env),
        messaging: sanitizeMessagingState(parsed.messaging),
        sessions: [...new Map((Array.isArray(parsed.sessions) ? parsed.sessions : []).filter(isRecord).map(x => [typeof x.id === 'string' && x.id ? x.id : uid('sess'), x])).values()].map(x => ({ ...x,
          id: typeof x.id === 'string' && x.id ? x.id : uid('sess'),
          title: typeof x.title === 'string' ? x.title : null,
          cwd: typeof x.cwd === 'string' ? x.cwd : null,
          started_at: ts(x.started_at), last_active: ts(x.last_active), ended_at: ts(x.ended_at) || null,
          messages: (Array.isArray(x.messages) ? x.messages : []).filter(isRecord).map(m => ({ role: ['user','assistant','system','tool'].includes(m.role) ? m.role : 'assistant', content: typeof m.content === 'string' ? m.content : '', reasoning_content: typeof m.reasoning_content === 'string' ? m.reasoning_content : null, timestamp: ts(m.timestamp) })),
          model: typeof x.model === 'string' && !isBanned(x.model) ? x.model.trim() : null,
          last_model: typeof x.last_model === 'string' && !isBanned(x.last_model) ? x.last_model.trim() : null,
          usage: { input: num(x.usage?.input), output: num(x.usage?.output), cached: Math.min(num(x.usage?.cached), num(x.usage?.input)), reasoning: num(x.usage?.reasoning), calls: num(x.usage?.calls) },
          usage_by_model: isRecord(x.usage_by_model) ? Object.entries(x.usage_by_model).reduce((acc, [k, v]) => {
            const key = k.trim(); if (!key || isBanned(key) || !isRecord(v)) return acc
            const cur = acc[key] || { input: 0, output: 0, cached: 0, reasoning: 0, calls: 0 }
            cur.input += num(v.input); cur.output += num(v.output); cur.cached += Math.min(num(v.cached), num(v.input)); cur.reasoning += num(v.reasoning); cur.calls += num(v.calls)
            acc[key] = cur; return acc
          }, Object.create(null)) : {} })),
        // 只保留有真消费方的辅助任务；旧版本存下的其余任务（含假重置
        // 残留的 __reset__ 键）读入时清掉，不再展示/假装生效。
        auxiliaryModels: isRecord(parsed.auxiliaryModels)
          ? Object.fromEntries(Object.entries(parsed.auxiliaryModels).filter(([k, v]) => AUX_TASKS.includes(k) && typeof v === 'string' && v.trim() && !isBanned(v)).map(([k, v]) => [k, v.trim()]))
          : {},
        customModels: sanitizeCustomModels(parsed.customModels),
        favorites: sanitizeFavorites(parsed.favorites),
        moa: sanitizeMoa(parsed.moa),
        skills: sanitizeSkills(parsed.skills),
        toolsetState: sanitizeToolsetState(parsed.toolsetState),
        cronJobs: [...new Map((Array.isArray(parsed.cronJobs) ? parsed.cronJobs : []).filter(isRecord).map(x => { const j = sanitizeCron(x); return [j.id, j] })).values()],
        cacheStats: isRecord(parsed.cacheStats) ? { input: num(parsed.cacheStats.input), cached: Math.min(num(parsed.cacheStats.cached), num(parsed.cacheStats.input)), requests: num(parsed.cacheStats.requests), attempts: num(parsed.cacheStats.attempts) } : { input: 0, cached: 0, requests: 0, attempts: 0 },
        profiles: (() => {
          const seen = new Set(); const out = []
          for (const x of (Array.isArray(parsed.profiles) ? parsed.profiles : [])) {
            if (!isRecord(x) || typeof x.name !== 'string' || !x.name.trim() || seen.has(x.name.trim())) continue
            seen.add(x.name.trim())
            out.push({ ...x, name: x.name.trim(), model: typeof x.model === 'string' && !isBanned(x.model) ? x.model.trim() : null,
              soul: typeof x.soul === 'string' ? x.soul : '', provider: typeof x.provider === 'string' && x.provider ? x.provider : PROVIDER_SLUG,
              skill_count: num(x.skill_count), has_env: x.has_env === true, is_default: Boolean(x.is_default) })
          }
          if (!out.length) return base.profiles
          let seenDefault = false
          for (const x of out) { if (x.is_default && seenDefault) x.is_default = false; if (x.is_default) seenDefault = true }
          if (!seenDefault) out[0].is_default = true
          return out
        })()
      }
    } catch {
      return defaultState()
    }
  }

  let saveTimer = null
  function writeStateSync() {
    fs.mkdirSync(dataDir, { recursive: true })
    const tmp = `${statePath}.tmp`
    fs.writeFileSync(tmp, JSON.stringify({ ...state, env: encodeEnvForDisk(state.env) }, null, 2), { mode: 0o600 })
    fs.renameSync(tmp, statePath)
  }
  function saveState() {
    clearTimeout(saveTimer)
    saveTimer = setTimeout(() => {
      try {
        writeStateSync()
      } catch (err) {
        log(`[reformed] 保存状态失败：${err.message}`)
      }
    }, 50)
  }
  // 退出/导入完成等关键点同步落盘，避免防抖窗口内丢数据。
  function flushState() {
    clearTimeout(saveTimer)
    try {
      writeStateSync()
    } catch (err) {
      log(`[reformed] 保存状态失败：${err.message}`)
    }
  }

  function remember(line) {
    const safeLine = configRedacts() ? redactSecretsText(String(line)) : String(line)
    const text = `[${new Date().toISOString()}] ${safeLine}`
    logLines.push(text)
    if (logLines.length > 500) logLines.splice(0, logLines.length - 500)
    log(text)
  }

  function gateway() {
    let cfg = {}
    try {
      cfg = getGatewayConfig() || {}
    } catch {
      cfg = {}
    }
    // mode=local 真生效：不走网关（已存地址/令牌保留，切回 remote 再用）。
    // 环境变量显式覆盖时主进程不传 mode=local，这里也不看环境变量兜底。
    if (cfg.mode === 'local') return { url: '', token: '', v1: '', mode: 'local' }
    const url = String(cfg.url || process.env.HERMES_REFORMED_GATEWAY_URL || '').trim()
    const token = String(cfg.token || process.env.HERMES_REFORMED_GATEWAY_TOKEN || '').trim()
    return { url, token, v1: gatewayV1Base(url), mode: 'remote' }
  }

  function gatewayHeaders(token) {
    return token ? { Authorization: `Bearer ${token}` } : {}
  }

  function normalizeModels(list) {
    return [...new Set((Array.isArray(list) ? list : [])
      .map(m => (typeof m === 'string' ? m : m?.id))
      .map(m => typeof m === 'string' ? m.trim() : m)
      .filter(m => typeof m === 'string' && m && !isBanned(m)))]
  }
  async function fetchModels(force = false) {
    const gw = gateway()
    if (!gw.v1) return []
    const key = `${gw.v1}|${gw.token ? crypto.createHash('sha256').update(gw.token).digest('hex').slice(0, 12) : ''}`
    if (!force && modelsCache.key === key && Date.now() - modelsCache.at < 30000) {
      return modelsCache.models
    }
    const res = await httpRequestJson(`${gw.v1}/models`, {
      headers: gatewayHeaders(gw.token),
      timeoutMs: 10000
    })
    if (res.status >= 300) {
      throw new Error(`网关 /v1/models 返回 ${res.status}：${(res.text || '').slice(0, 200)}`)
    }
    const list = Array.isArray(res.json?.data) ? res.json.data : Array.isArray(res.json) ? res.json : []
    const models = normalizeModels(list)
    modelsCache = { at: Date.now(), key, models }
    return models
  }

  async function probeGateway(candidate) {
    const gw = candidate
      ? { url: candidate.url || '', token: candidate.token || '', v1: gatewayV1Base(candidate.url) }
      : gateway()
    if (!gw.v1) return { ok: false, error: NO_GATEWAY, models: [] }
    const key = `${gw.v1}|${gw.token ? crypto.createHash('sha256').update(gw.token).digest('hex').slice(0, 12) : ''}`
    if (!candidate && probeCache.key === key && Date.now() - probeCache.at < 10000) {
      return { ok: probeCache.ok, error: probeCache.error, models: modelsCache.models }
    }
    try {
      const res = await httpRequestJson(`${gw.v1}/models`, {
        headers: gatewayHeaders(gw.token),
        timeoutMs: 8000
      })
      if (res.status >= 300) {
        const error = `网关返回 ${res.status}：${(res.text || '').slice(0, 200)}`
        if (!candidate) probeCache = { at: Date.now(), key, ok: false, error }
        return { ok: false, error, models: [] }
      }
      const list = Array.isArray(res.json?.data) ? res.json.data : Array.isArray(res.json) ? res.json : []
      const models = normalizeModels(list)
      if (!candidate) {
        probeCache = { at: Date.now(), key, ok: true, error: '' }
        modelsCache = { at: Date.now(), key, models }
      }
      return { ok: true, error: '', models }
    } catch (err) {
      const error = `连不上网关 ${redactUrl(gw.url)}：${err.message}`
      if (!candidate) probeCache = { at: Date.now(), key, ok: false, error }
      return { ok: false, error, models: [] }
    }
  }

  function customModelIds() {
    return (Array.isArray(state.customModels) ? state.customModels : []).map(c => c.id).filter(Boolean)
  }
  async function availableModelIds() {
    let gatewayModels
    try {
      gatewayModels = await fetchModels()
    } catch (err) {
      // 网关不可达/返回错误必须向上传播，调用方才能区分「网关不可达」
      // 与「网关可达但没有该模型」，不能悄悄退化成只有自定义模型。
      const error = new Error(`网关不可达：${err instanceof Error ? err.message : String(err)}`)
      error.code = 'GATEWAY_UNREACHABLE'
      error.cause = err
      throw error
    }
    return [...new Set([...gatewayModels, ...customModelIds()])].filter(m => !isBanned(m))
  }

  async function currentModel() {
    try {
      const models = await availableModelIds()
      if (state.model && !isBanned(state.model) && models.includes(state.model)) return state.model
      return MODEL_CHAIN.find(m => models.includes(m)) || models[0] || ''
    } catch {
      return state.model && !isBanned(state.model) ? state.model : ''
    }
  }

  // ----- 会话 -----
  function findSession(id) {
    return state.sessions.find(s => s.id === id) || null
  }

  function createSession({ cwd = '', title = null, messages = [] } = {}) {
    const ts = nowSec()
    const session = {
      id: uid('sess'),
      title: typeof title === 'string' ? title : null,
      cwd: typeof cwd === 'string' && cwd ? cwd : null,
      model: state.model || null,
      started_at: ts,
      last_active: ts,
      ended_at: null,
      messages: (Array.isArray(messages) ? messages : []).filter(isRecord).map(m => ({
        role: ['user','assistant','system','tool'].includes(m.role) ? m.role : 'assistant',
        content: typeof m.content === 'string' ? m.content : '',
        timestamp: ts
      })),
      usage: { input: 0, output: 0, calls: 0 }
    }
    state.sessions.unshift(session)
    saveState()
    return session
  }

  // 导入迁移过来的旧会话（migrate.cjs 解析出的 JSON/JSONL 与 state.db）。
  // 按 imported_id 去重，重复导入不产生副本；只接受 user/assistant/system/tool
  // 消息，内容统一成字符串。限制单会话消息数与单条长度，保留标题/模型/时间/用量。
  function importSessions(imported) {
    const known = new Set(state.sessions.map(s => s.imported_id || s.id))
    let added = 0
    let skipped = 0
    const MAX_IMPORT_MESSAGES = 2000
    const MAX_IMPORT_CHARS = 200000
    for (const item of Array.isArray(imported) ? imported : []) {
      if (!isRecord(item)) { skipped += 1; continue }
      const importedId = typeof item.id === 'string' ? item.id.trim() : (typeof item.id === 'number' ? `num-${item.id}` : '')
      if (importedId && known.has(importedId)) { skipped += 1; continue }
      const messages = []
      const rawMessages = Array.isArray(item.messages) ? item.messages : []
      const kept = rawMessages.length > MAX_IMPORT_MESSAGES ? rawMessages.slice(-MAX_IMPORT_MESSAGES) : rawMessages
      for (const m of kept) {
        if (!isRecord(m) || !['user', 'assistant', 'system', 'tool'].includes(m.role)) continue
        let content = typeof m.content === 'string'
          ? m.content
          : Array.isArray(m.content)
            ? m.content.map(part => (typeof part === 'string' ? part : String(part?.text || ''))).join('')
            : ''
        if (!content && typeof m.reasoning_content === 'string') content = m.reasoning_content
        if (!content) continue
        if (content.length > MAX_IMPORT_CHARS) content = `${content.slice(0, MAX_IMPORT_CHARS)}\n…（已截断）`
        const rawTs = typeof m.timestamp === 'string' ? Date.parse(m.timestamp) : Number(m.timestamp)
        const safeContent = maybeRedact(content)
        const reasoning = typeof m.reasoning_content === 'string' && m.reasoning_content ? maybeRedact(m.reasoning_content) : null
        messages.push({
          role: m.role,
          content: safeContent,
          ...(reasoning ? { reasoning_content: reasoning } : {}),
          timestamp: ts(Number.isFinite(rawTs) && rawTs > 0 ? (rawTs > 1e11 ? rawTs / 1000 : rawTs) : 0) || nowSec()
        })
      }
      if (!messages.length) { skipped += 1; continue }
      const startedRaw = typeof item.started_at === 'string' ? Date.parse(item.started_at) : Number(item.started_at)
      const started = ts(startedRaw > 1e11 ? startedRaw / 1000 : startedRaw) || messages[0].timestamp
      const lastRaw = typeof item.last_active === 'string' ? Date.parse(item.last_active) : Number(item.last_active)
      const lastActive = ts(lastRaw > 1e11 ? lastRaw / 1000 : lastRaw) || messages[messages.length - 1].timestamp
      const safeId = /^[A-Za-z0-9._-]{1,128}$/.test(importedId) && !state.sessions.some(s => s.id === importedId)
      const rawUsage = isRecord(item.usage) ? item.usage : {}
      const importedTitle = typeof item.title === 'string' && item.title.trim() ? item.title.trim().slice(0, 200) : null
      state.sessions.push({
        id: safeId ? importedId : uid('sess'),
        imported_id: importedId || null,
        title: importedTitle ? maybeRedact(importedTitle) : null,
        cwd: typeof item.cwd === 'string' ? item.cwd : null,
        model: typeof item.model === 'string' && item.model.trim() && !isBanned(item.model) ? item.model.trim() : null,
        started_at: started,
        last_active: Math.max(lastActive, started),
        ended_at: ts(item.ended_at) || null,
        messages,
        usage: {
          input: num(rawUsage.input),
          output: num(rawUsage.output),
          cached: Math.min(num(rawUsage.cached), num(rawUsage.input)),
          reasoning: num(rawUsage.reasoning),
          calls: num(rawUsage.calls)
        }
      })
      if (importedId) known.add(importedId)
      added += 1
    }
    if (added) {
      state.sessions.sort((a, b) => b.last_active - a.last_active)
      flushState()
    }
    return { imported: added, skipped }
  }

  // 统一迁移入口：会话（json + state.db）、config.yaml 子集、技能、记忆。
  function importLegacyData(payload = {}) {
    const out = { importedSessions: 0, skippedSessions: 0, skillsAdded: 0, skillsUpdated: 0, configImported: false, memoryImported: false }
    if (isRecord(payload.config) || (typeof payload.model === 'string' && payload.model.trim())) {
      const incoming = isRecord(payload.config) ? { ...payload.config } : {}
      const strip = (tpl, val) => {
        if (!isRecord(tpl) || !isRecord(val)) return val
        return Object.fromEntries(Object.entries(val).filter(([k]) => k in tpl).map(([k, v]) => [k, strip(tpl[k], v)]))
      }
      const clean = { ...strip(DEFAULT_CONFIG, incoming) }
      const model = typeof payload.model === 'string' ? payload.model.trim() : ''
      if (model && !isBanned(model)) clean.model = model
      if (Object.keys(clean).length) {
        state.config = sanitizeConfig(deepMerge(deepMerge(structuredClone(DEFAULT_CONFIG), state.config), clean))
        if (state.config.model && !isBanned(state.config.model)) state.model = state.config.model
        out.configImported = true
      }
    }
    const imp = importSessions(Array.isArray(payload.sessions) ? payload.sessions : [])
    out.importedSessions = imp.imported
    out.skippedSessions = imp.skipped
    const merged = mergeSkills(payload.skills)
    out.skillsAdded = merged.added
    out.skillsUpdated = merged.updated
    if (typeof payload.soul === 'string' && payload.soul.trim()) {
      const defaultProfile = state.profiles.find(p => p.is_default)
      if (defaultProfile) {
        const incoming = payload.soul.trim()
        if (!defaultProfile.soul.includes(incoming)) {
          const next = [defaultProfile.soul.trim(), incoming].filter(Boolean).join('\n\n')
          defaultProfile.soul = next.length > 64000 ? `${next.slice(0, 64000)}\n…（已截断）` : next
          out.memoryImported = true
        }
      }
    }
    flushState()
    return out
  }

  // 备份导出/导入：仅包含 state 与 sessions 等非密钥数据；env 密钥（加密落盘）不导出，
  // MCP server 的 env/headers 与其他配置里的密钥类值也会在导出前剥离，避免备份文件
  // 成为明文/可移植凭据，UI 会如实说明。
  function backupExport() {
    return {
      format: 'hermes-reformed-backup',
      version: 1,
      exported_at: new Date().toISOString(),
      app_version: version,
      model: state.model,
      config: sanitizeConfigForBackup(state.config),
      sessions: state.sessions,
      cronJobs: state.cronJobs,
      auxiliaryModels: state.auxiliaryModels,
      customModels: state.customModels,
      favorites: state.favorites,
      moa: state.moa,
      skills: state.skills,
      toolsetState: state.toolsetState,
      profiles: state.profiles,
      cacheStats: state.cacheStats
    }
  }

  function importBackup(input) {
    const backup = isRecord(input?.backup) ? input.backup : input
    if (!isRecord(backup)) return { ok: false, error: '备份必须是 JSON 对象' }
    if (backup.format !== 'hermes-reformed-backup') return { ok: false, error: '不是 Hermes Reformed 备份文件（format 不匹配）' }
    if (Number(backup.version) !== 1) return { ok: false, error: '不支持的备份版本（仅支持 version=1）' }
    const data = isRecord(backup.data) ? { ...backup.data, ...backup } : backup
    const out = {
      ok: true,
      importedSessions: 0,
      skippedSessions: 0,
      configImported: false,
      skillsAdded: 0,
      skillsUpdated: 0,
      profilesRestored: 0,
      cronJobsAdded: 0,
      cronJobsOverwritten: 0,
      cronJobsSkipped: 0,
      backupExportedAt: typeof backup.exported_at === 'string' ? backup.exported_at : null
    }
    let changed = false
    if (isRecord(data.config)) {
      const strip = (tpl, val) => {
        if (!isRecord(tpl) || !isRecord(val)) return val
        return Object.fromEntries(Object.entries(val).filter(([k]) => k in tpl).map(([k, v]) => [k, strip(tpl[k], v)]))
      }
      const clean = { ...strip(DEFAULT_CONFIG, data.config) }
      if (typeof data.model === 'string' && data.model.trim() && !isBanned(data.model)) clean.model = data.model.trim()
      else if (isBanned(clean.model)) delete clean.model
      state.config = sanitizeConfig(deepMerge(deepMerge(structuredClone(DEFAULT_CONFIG), state.config), clean))
      if (state.config.model && !isBanned(state.config.model)) state.model = state.config.model
      out.configImported = true
      changed = true
    }
    if (typeof data.model === 'string' && data.model.trim() && !isBanned(data.model)) {
      state.model = data.model.trim()
      state.config.model = state.model
      changed = true
    }
    if (Array.isArray(data.sessions)) {
      const imp = importSessions(data.sessions.slice(0, 5000))
      out.importedSessions = imp.imported
      out.skippedSessions = imp.skipped
      if (imp.imported) changed = true
    }
    if (Array.isArray(data.customModels)) { state.customModels = sanitizeCustomModels(data.customModels); changed = true }
    if (Array.isArray(data.favorites)) { state.favorites = sanitizeFavorites(data.favorites); changed = true }
    if (isRecord(data.moa)) { state.moa = sanitizeMoa(data.moa); changed = true }
    if (isRecord(data.auxiliaryModels)) {
      state.auxiliaryModels = Object.fromEntries(Object.entries(data.auxiliaryModels)
        .filter(([k, v]) => AUX_TASKS.includes(k) && typeof v === 'string' && v.trim() && !isBanned(v))
        .map(([k, v]) => [k, v.trim()]))
      changed = true
    }
    if (isRecord(data.toolsetState)) {
      state.toolsetState = sanitizeToolsetState(data.toolsetState)
      syncToolsetsToConfig()
      changed = true
    }
    if (Array.isArray(data.skills)) {
      const merged = mergeSkills(data.skills)
      out.skillsAdded = merged.added
      out.skillsUpdated = merged.updated
      if (merged.added || merged.updated) changed = true
    }
    if (Array.isArray(data.cronJobs)) {
      // 按 id 合并：备份里没有的本地任务保留；同 id 覆盖并计数；
      // 无效条目跳过并计数，不再整表替换导致本地任务丢失。
      let added = 0
      let overwritten = 0
      let skipped = 0
      const indexById = new Map(state.cronJobs.map((job, index) => [job.id, index]))
      for (const item of data.cronJobs) {
        if (!isRecord(item)) { skipped += 1; continue }
        const job = sanitizeCron(item)
        if (!job.prompt?.trim() || !job.schedule.expr.trim()) { skipped += 1; continue }
        if (indexById.has(job.id)) {
          state.cronJobs[indexById.get(job.id)] = job
          overwritten += 1
        } else {
          indexById.set(job.id, state.cronJobs.length)
          state.cronJobs.push(job)
          added += 1
        }
      }
      out.cronJobsAdded = added
      out.cronJobsOverwritten = overwritten
      out.cronJobsSkipped = skipped
      if (added || overwritten) changed = true
    }
    if (Array.isArray(data.profiles)) {
      let count = 0
      for (const item of data.profiles.slice(0, 100)) {
        if (!isRecord(item) || typeof item.name !== 'string' || !item.name.trim()) continue
        const name = item.name.trim()
        if (!/^[A-Za-z0-9._-]{1,64}$/.test(name) || state.profiles.some(p => p.name === name)) continue
        state.profiles.push({
          name,
          is_default: false,
          model: typeof item.model === 'string' && !isBanned(item.model) ? item.model.trim() : null,
          provider: PROVIDER_SLUG,
          skill_count: num(item.skill_count),
          has_env: item.has_env === true,
          soul: typeof item.soul === 'string' ? item.soul.slice(0, 64000) : ''
        })
        count += 1
      }
      const defaultIncoming = data.profiles.find(p => isRecord(p) && p.is_default === true)
      if (defaultIncoming && typeof defaultIncoming.soul === 'string' && defaultIncoming.soul.trim()) {
        const current = state.profiles.find(p => p.is_default)
        if (current && !current.soul) current.soul = defaultIncoming.soul.slice(0, 64000)
      }
      out.profilesRestored = count
      if (count) changed = true
    }
    if (isRecord(data.cacheStats)) {
      state.cacheStats = { input: num(data.cacheStats.input), cached: Math.min(num(data.cacheStats.cached), num(data.cacheStats.input)), requests: num(data.cacheStats.requests), attempts: num(data.cacheStats.attempts) }
      changed = true
    }
    if (!changed) return { ok: false, error: '备份文件里没有可导入的配置或会话' }
    saveState()
    flushState()
    return out
  }

  function migrationStatus() {
    let marker = null
    const candidates = [path.join(dataDir, 'hermes-migration.json'), path.join(path.dirname(dataDir), 'hermes-migration.json')]
    for (const file of candidates) {
      try {
        marker = JSON.parse(fs.readFileSync(file, 'utf8'))
        break
      } catch { /* 试下一个路径 */ }
    }
    return {
      ok: true,
      has_marker: Boolean(marker),
      marker: isRecord(marker) ? marker : null,
      counts: isRecord(marker?.counts) ? marker.counts : null,
      db_error: typeof marker?.dbError === 'string' ? marker.dbError : null,
      db_error_permanent: marker?.dbErrorPermanent === true,
      last_migrated_at: typeof marker?.at === 'string' ? marker.at : null,
      sessions_total: state.sessions.length,
      skills_total: state.skills.length,
      state_file: statePath,
      data_dir: dataDir,
      can_rerun: true
    }
  }

  function sessionInfo(s) {
    const firstUser = s.messages.find(m => m.role === 'user')
    return {
      id: s.id,
      title: s.title || null,
      preview: firstUser ? String(firstUser.content).slice(0, 120) : null,
      model: s.model || state.model || null,
      source: 'desktop',
      cwd: s.cwd || null,
      started_at: s.started_at,
      last_active: s.last_active,
      ended_at: s.ended_at,
      message_count: s.messages.length,
      tool_call_count: 0,
      input_tokens: s.usage?.input || 0,
      output_tokens: s.usage?.output || 0,
      is_active: inflight.has(s.id)
    }
  }

  function publicMessages(session) {
    if (state.config?.display?.show_reasoning !== false) return session.messages
    return session.messages.map(m => ({ ...m, reasoning_content: null }))
  }

  function runtimeInfo(session) {
    return {
      model: session?.model || state.model || '',
      provider: PROVIDER_SLUG,
      cwd: session?.cwd || state.config?.terminal?.cwd || '',
      branch: '',
      personality: state.config?.display?.personality || 'none',
      reasoning_effort: state.config?.agent?.reasoning_effort || '',
      show_reasoning: state.config?.display?.show_reasoning !== false,
      moa_preset: state.moa?.preset || '',
      service_tier: state.config?.agent?.service_tier || '',
      fast: false,
      running: session ? inflight.has(session.id) : false,
      version,
      desktop_contract: 1,
      skills: {},
      tools: {},
      usage: usageOf(session)
    }
  }

  function usageOf(session) {
    const u = session?.usage || { input: 0, output: 0, calls: 0 }
    const cached = Math.min(u.cached || 0, u.input || 0)
    const agg = state.cacheStats || { input: 0, cached: 0, requests: 0 }
    return {
      calls: u.calls || 0, input: u.input || 0, output: u.output || 0,
      total: (u.input || 0) + (u.output || 0),
      cached_tokens: cached, cache_hit_rate_percent: hitRate(cached, u.input || 0),
      aggregate_cached_tokens: Math.min(agg.cached || 0, agg.input || 0), aggregate_input_tokens: agg.input || 0,
      aggregate_requests: agg.requests || 0, aggregate_attempts: agg.attempts || agg.requests || 0,
      aggregate_cache_hit_rate_percent: hitRate(agg.cached || 0, agg.input || 0)
    }
  }

  function emitEvent(type, sessionId, payload) {
    const frame = { jsonrpc: '2.0', method: 'event', params: { type, session_id: sessionId || undefined, payload } }
    for (const client of wsClients) client.sendJson(frame)
  }

  // ----- 聊天：桥到 /v1/chat/completions 流式 -----
  async function* withStall(res, stallMs, model) {
    const iter = res[Symbol.asyncIterator]()
    try {
      for (;;) {
        let timer
        const next = await Promise.race([
          iter.next(),
          new Promise((_, reject) => { if (!Number.isFinite(stallMs)) return; timer = setTimeout(() => {
            const e = new Error(`流式响应 ${stallMs / 1000} 秒无字节（524 类停滞，模型 ${model}）`); e.status = 524; reject(e)
          }, stallMs) })
        ]).finally(() => clearTimeout(timer))
        if (next.done) break
        yield next.value
      }
    } catch (e) {
      try { res.destroy() } catch {}
      throw e
    }
  }

  // 辅助模型 title_generation：会话尚无标题时用该模型生成标题。
  // 失败/超时/空标题一律返回 null，调用方回退首条用户消息截断，不阻塞回复。
  async function generateAuxTitle(session, assistantText, signal) {
    const model = String(state.auxiliaryModels?.title_generation || '').trim()
    if (!model || isBanned(model) || session.title) return null
    const gw = gateway()
    if (!gw.v1) return null
    const firstUser = String(session.messages.find(m => m.role === 'user')?.content || '').slice(0, 500)
    if (!firstUser) return null
    try {
      const res = await httpRequestJson(`${gw.v1}/chat/completions`, {
        method: 'POST',
        headers: gatewayHeaders(gw.token),
        timeoutMs: 15000,
        signal,
        body: {
          model,
          stream: false,
          messages: [
            { role: 'system', content: '为会话生成一个简短标题：只输出标题本身，不超过 20 个字，不要引号、不要句号、不要解释。' },
            { role: 'user', content: `用户：${firstUser}\n助手：${String(assistantText || '').slice(0, 500)}` }
          ]
        }
      })
      if (res.status >= 300) return null
      const raw = res.json?.choices?.[0]?.message?.content
      const title = String(typeof raw === 'string' ? raw : '')
        .split('\n')[0].trim().replace(/^["'「『《]+|["'」』》。.]+$/g, '').trim().slice(0, 60)
      return title ? { title, model, usage: res.json?.usage || null } : null
    } catch {
      return null
    }
  }

  async function runChat(session, text) {
    const gw = gateway()
    const controller = new AbortController()
    inflight.set(session.id, controller)
    let assistantText = ''
    let reasoningText = ''
    let usage = null
    let usedModel = ''
    let attemptCountOuter = 0
    let failedToolCalls = []
    let successToolCalls = []
    const failedUsage = { input: 0, output: 0, cached: 0, reasoning: 0 }
    const failedByModel = Object.create(null)
    try {
      if (!gw.v1) throw new Error(NO_GATEWAY)
      let preferred = String(session.model || state.model || (await currentModel()) || '').trim()
      if (isBanned(preferred)) preferred = MODEL_CHAIN[0]
      const mainPreferred = preferred
      // 辅助模型 vision：本轮带图片附件（且不是 text 模式只发文件名）时
      // 首选视觉模型，失败仍按主链 fallback；用完不改会话/全局主模型。
      const auxVisionModel = (() => {
        const m = String(state.auxiliaryModels?.vision || '').trim()
        const hasImages = (pendingImages.get(session.id) || []).length > 0
        return m && !isBanned(m) && hasImages && state.config?.agent?.image_input_mode !== 'text' ? m : ''
      })()
      if (auxVisionModel) preferred = auxVisionModel
      let available = null
      try { available = await fetchModels() } catch { available = null }
      let attempts = [...new Set([preferred, mainPreferred, ...MODEL_CHAIN].filter(m => m && !isBanned(m)))]
      if (available) {
        const usable = available.filter(m => !isBanned(m))
        const inGw = attempts.filter(m => usable.includes(m))
        attempts = inGw.length ? inGw : (usable.includes(preferred) ? [preferred] : usable.slice(0, 1))
        if (!attempts.length) throw new Error('网关没有可用模型，请检查网关渠道。')
      } else {
        attempts = attempts.slice(0, 1) // 模型表拉不到时不盲试整条链
      }
      if (!attempts.length) throw new Error('网关没有返回可用模型（/v1/models 为空），请检查网关配置。')
      emitEvent('session.info', session.id, { ...runtimeInfo(session), running: true })
      emitEvent('message.start', session.id, {})
      const history = session.messages
        .filter(m => ['system', 'user', 'assistant'].includes(m.role) && String(m.content || '').trim())
        .map(m => ({ role: m.role, content: String(m.content) }))
      // 输出格式（Victor）：说明段 / 代码段 / 最终总结 分段分隔，不混排。
      const formatRule = '输出格式要求：回复按三段分隔——先「说明」段讲清思路与结论；涉及代码时单独用「代码」段并放进代码块；最后「总结」段收尾。三段用标题或空行明确分隔，不要把说明、代码、总结混在同一段。无代码时省略代码段。'
      const systemParts = [formatRule]
      const personality = personalityPrompt(state.config?.display?.personality)
      if (personality) systemParts.push(personality)
      systemParts.push(approvalPolicyPrompt(state.config))
      if (state.config?.agent?.tool_use_enforcement !== false) {
        systemParts.push('工具使用要求：需要读取文件、执行命令或获取实时信息时，优先调用可用工具完成，不要凭空编造结果。')
      }
      const enabledSkills = (state.skills || []).filter(s => s.enabled !== false)
      if (enabledSkills.length) {
        const skillLines = enabledSkills.slice(0, 50).map(s => `- ${s.name}：${s.description || '（无描述）'}`)
        systemParts.push(`已启用技能（按需参考）：\n${skillLines.join('\n')}`)
      }
      const tz = String(state.config?.timezone || '').trim()
      if (tz) {
        try {
          const nowText = new Intl.DateTimeFormat('zh-CN', { timeZone: tz, dateStyle: 'full', timeStyle: 'medium', hour12: false }).format(new Date())
          systemParts.push(`当前时间（时区 ${tz}）：${nowText}`)
        } catch { /* sanitize 已校验，兜底忽略 */ }
      }
      if (state.config?.memory?.user_profile_enabled !== false) {
        const rawSoul = String(state.profiles.find(p => p.is_default)?.soul || '').trim()
        if (rawSoul) {
          const userLimit = Math.max(100, Math.floor(Number(state.config?.memory?.user_char_limit) || 1375))
          const soul = rawSoul.length > userLimit ? `${rawSoul.slice(0, userLimit)}\n…（已按画像容量上限截断）` : rawSoul
          systemParts.push(`用户档案（SOUL）：\n${soul}`)
        }
      }
      if (state.config?.memory?.memory_enabled !== false) {
        const recall = state.sessions
          .filter(other => other.id !== session.id)
          .map(other => String(other.title || other.messages.find(m => m.role === 'user')?.content || '').trim().slice(0, 80))
          .filter(Boolean)
          .slice(0, 5)
        if (recall.length) {
          const memoryLimit = Math.max(100, Math.floor(Number(state.config?.memory?.memory_char_limit) || 2200))
          const body = recall.map(t => `- ${t}`).join('\n')
          const clipped = body.length > memoryLimit ? `${body.slice(0, memoryLimit)}\n…（已按记忆容量上限截断）` : body
          systemParts.push(`跨会话记忆（最近其他会话主题）：\n${clipped}`)
        }
      }
      let messages = history[0]?.role === 'system'
        ? [{ role: 'system', content: `${history[0].content}\n\n${systemParts.join('\n\n')}` }, ...history.slice(1)]
        : [{ role: 'system', content: systemParts.join('\n\n') }, ...history]
      // 图片附件：按 agent.image_input_mode 决定原图 / 仅文件名。
      const images = pendingImages.get(session.id) || []
      pendingImages.delete(session.id)
      const imageMode = state.config?.agent?.image_input_mode || 'auto'
      const applyImages = (msgs, asText) => {
        if (!images.length) return msgs
        const out = msgs.map(m => ({ ...m }))
        const lastUser = [...out].reverse().find(m => m.role === 'user')
        if (!lastUser) return out
        if (asText) {
          lastUser.content = `${lastUser.content}\n${images.map(i => `[图片附件：${i.name}（文本模式，未发送图片内容）]`).join('\n')}`
        } else {
          lastUser.content = [
            { type: 'text', text: String(lastUser.content) },
            ...images.map(i => ({ type: 'image_url', image_url: { url: i.dataUrl } }))
          ]
        }
        return out
      }
      messages = applyImages(messages, imageMode === 'text')
      // model_context_length：发送前按估算 tokens 截断最早历史（0 = 不限）。
      // compression.enabled 时按 threshold 提前裁剪；protect_last_n 保护最近 N 条
      // （历史短于 N 条时不保护，避免永远裁不掉）；target_ratio 仅保存不执行摘要。
      const contextLimit = Number(state.config?.model_context_length) || 0
      if (contextLimit > 0) {
        const est = m => Math.ceil((typeof m.content === 'string' ? m.content.length : JSON.stringify(m.content).length) / 2) + 4
        const compressionOn = state.config?.compression?.enabled !== false
        const threshold = compressionOn ? Math.min(0.99, Math.max(0.1, Number(state.config?.compression?.threshold) || 0.85)) : 1
        const budget = Math.max(1, Math.floor(contextLimit * threshold))
        const protectLastN = Math.max(0, Math.floor(Number(state.config?.compression?.protect_last_n ?? 20)))
        let total = messages.reduce((sum, m) => sum + est(m), 0)
        while (total > budget && messages.length > 2) {
          const protect = messages.length > protectLastN ? protectLastN : 0
          const maxIndex = messages.length - Math.max(1, protect)
          const idx = messages.findIndex((m, i) => i > 0 && m.role !== 'system' && i < maxIndex)
          if (idx < 0) break
          total -= est(messages[idx])
          messages.splice(idx, 1)
        }
      }
      const streaming = state.config?.streaming?.enabled !== false // 默认开流式，防长推理无字节被 524 掐断
      const stallRaw = String(process.env.HERMES_STREAM_STALL_SECS || '').trim(); const stallNum = Number(stallRaw); const stallMs = /^([+-]?(0+(\.0*)?|\.0+)([eE][+-]?\d+)?|0[xX]0+)$/.test(stallRaw) ? Infinity : (stallRaw !== '' && Number.isFinite(stallNum) && stallNum >= 0 ? Math.min(3600, Math.max(0.2, stallNum)) : 90) * 1000
      let lastErr = null
      let attemptCount = 0
      let autoImageTextRetried = false
      // MoA 预设：并行询问预设里的链上模型（非流式），取最长非空回复；全部失败则回退普通单模型链。
      let moaChosen = null
      const moaPreset = MOA_PRESETS[state.moa?.preset] || null
      if (moaPreset) {
        const moaModels = moaPreset.models.filter(m => !isBanned(m))
        const reqFields = reasoningRequestFields(state.config)
        const settled = await Promise.allSettled(moaModels.map(async model => {
          const res = await httpRequestJson(`${gw.v1}/chat/completions`, {
            method: 'POST',
            headers: gatewayHeaders(gw.token),
            timeoutMs: 60000,
            signal: controller.signal,
            body: { model, messages, stream: false, ...reqFields }
          })
          if (res.status >= 300) throw new Error(`HTTP ${res.status}`)
          const content = res.json?.choices?.[0]?.message?.content
          if (typeof content !== 'string' || !content.trim()) throw new Error('空回复')
          return { model, content: content.trim(), usage: res.json?.usage || null }
        }))
        const ok = settled.filter(r => r.status === 'fulfilled').map(r => r.value)
        if (ok.length) {
          ok.sort((a, b) => b.content.length - a.content.length)
          moaChosen = ok[0]
          usedModel = moaChosen.model
          assistantText = moaChosen.content
          const total = { input: 0, output: 0, cached: 0, reasoning: 0 }
          for (const r of ok) { const u = usageNumbers(r.usage); total.input += u.input; total.output += u.output; total.cached += u.cached; total.reasoning += u.reasoning }
          usage = { prompt_tokens: total.input, completion_tokens: total.output, prompt_tokens_details: { cached_tokens: total.cached }, completion_tokens_details: { reasoning_tokens: total.reasoning } }
          attemptCount = ok.length
          attemptCountOuter = ok.length
          successToolCalls = []
          emitEvent('message.delta', session.id, { text: assistantText })
          remember(`[reformed] MoA 预设 ${state.moa?.preset} 并行 ${ok.length}/${moaModels.length} 模型，采用最长回复（模型 ${usedModel}）`)
        }
      }
      if (!moaChosen) {
      for (let ai = 0; ai < attempts.length; ai += 1) {
        const model = attempts[ai]
        attemptCount += 1; attemptCountOuter = attemptCount
        assistantText = ''; reasoningText = ''; usage = null
        const toolCalls = new Map()
        try {
          const body = { model, messages, stream: streaming, ...(streaming ? { stream_options: { include_usage: true } } : {}), ...reasoningRequestFields(state.config) }
          const maxTurns = Number(state.config?.agent?.max_turns) || 0
          if (maxTurns > 0) body.max_turns = Math.floor(maxTurns)
          const serviceTier = String(state.config?.agent?.service_tier || '').trim()
          if (serviceTier) body.service_tier = serviceTier
          const parsed = new URL(`${gw.v1}/chat/completions`)
          const client = parsed.protocol === 'https:' ? https : http
          const payload = Buffer.from(JSON.stringify(body))
          let reqRef = null
          const res = await new Promise((resolve, reject) => {
            const timer = Number.isFinite(stallMs) ? setTimeout(() => {
              reqRef?.destroy()
              const e = new Error(`等待响应头 ${stallMs / 1000} 秒无字节（524 类停滞，模型 ${model}）`); e.status = 524; reject(e)
            }, stallMs) : null
            const req = client.request(parsed, {
              method: 'POST',
              headers: { 'Content-Type': 'application/json', 'Content-Length': payload.length,
                Accept: streaming ? 'text/event-stream' : 'application/json', ...gatewayHeaders(gw.token) },
              signal: controller.signal
            }, r => { clearTimeout(timer); resolve(r) })
            reqRef = req
            req.on('error', e => { clearTimeout(timer); reject(e) }); req.write(payload); req.end()
          }).catch(e => { reqRef?.destroy(); throw e })
          if ((res.statusCode || 500) >= 300) {
            const chunks = []
            for await (const c of withStall(res, stallMs, model)) chunks.push(c)
            const errText = Buffer.concat(chunks).toString('utf8')
            try { const ej = JSON.parse(errText); if (ej.usage) usage = ej.usage } catch {}
            const err = new Error(`网关返回 ${res.statusCode}（模型 ${model}）：${errText.slice(0, 300)}`)
            err.status = res.statusCode; err.retryAfter = Number(res.headers['retry-after']) || Math.max(0, (Date.parse(res.headers['retry-after'] || '') - Date.now()) / 1000) || 0; throw err
          }
          const handleChunk = chunk => {
            if (chunk.usage) usage = chunk.usage
            if (chunk.error) { const e = new Error(`网关错误：${chunk.error.message || JSON.stringify(chunk.error).slice(0, 200)}`); e.status = Number(chunk.error.code) || 502; throw e }
            if (chunk.usage) usage = chunk.usage
            const delta = chunk.choices?.[0]?.delta || {}
            const reasoning = delta.reasoning_content || delta.reasoning
            if (typeof reasoning === 'string' && reasoning) { const hadR = Boolean(reasoningText.trim()); reasoningText += reasoning; if (state.config?.display?.show_reasoning !== false && (hadR || reasoning.trim())) emitEvent('reasoning.delta', session.id, { text: hadR ? reasoning : reasoningText }) }
            if (typeof delta.content === 'string' && delta.content) { const hadText = Boolean(assistantText.trim()); assistantText += delta.content; if (hadText || delta.content.trim()) emitEvent('message.delta', session.id, { text: hadText ? delta.content : assistantText }) }
            if (Array.isArray(delta.tool_calls)) for (const tc of delta.tool_calls) {
              const idx = tc.index ?? 0; const existing = toolCalls.get(idx)
              if (!existing) {
                const entry = { id: tc.id || uid('tool'), name: tc.function?.name || 'tool', args: tc.function?.arguments || '' }
                const blockedRule = catastrophicCommandMatch(entry.args)
                if (blockedRule) entry.blocked = blockedRule
                toolCalls.set(idx, entry)
                if (!entry.blocked) emitEvent('tool.start', session.id, { tool_id: entry.id, name: entry.name, args: entry.args, preview: entry.name })
              } else {
                if (tc.function?.arguments) existing.args += tc.function.arguments
                if (tc.function?.name) existing.name = tc.function.name
                if (!existing.blocked) {
                  const blockedRule = catastrophicCommandMatch(existing.args)
                  if (blockedRule) existing.blocked = blockedRule
                }
              }
            }
          }
          if (String(res.headers['content-type'] || '').includes('application/json')) {
            const chunks = []
            for await (const c of withStall(res, stallMs, model)) chunks.push(c)
            const json = JSON.parse(Buffer.concat(chunks).toString('utf8') || '{}')
            if (json.usage) usage = json.usage
            if (json.error) { const e = new Error(`网关错误：${json.error.message || 'unknown'}`); e.status = Number(json.error.code) || 502; throw e }
            const msg = json.choices?.[0]?.message || {}
            if (Array.isArray(msg.tool_calls)) handleChunk({ choices: [{ delta: { tool_calls: msg.tool_calls.map((tc, i) => ({ ...tc, index: i })) } }] })
            if (msg.reasoning_content) handleChunk({ choices: [{ delta: { reasoning_content: msg.reasoning_content } }] })
            if (msg.content) handleChunk({ choices: [{ delta: { content: msg.content } }] })
            usage = json.usage || usage
          } else {
            let buffer = ''
            const decoder = new StringDecoder('utf8')
            const handleData = data => { if (!data || data === '[DONE]') return; let parsed; try { parsed = JSON.parse(data) } catch { return } handleChunk(parsed) }
            for await (const value of withStall(res, stallMs, model)) {
              buffer += decoder.write(value).replace(/\r\n/g, '\n').replace(/\r/g, '\n')
              let sep
              while ((sep = buffer.indexOf('\n\n')) >= 0) {
                const block = buffer.slice(0, sep); buffer = buffer.slice(sep + 2)
                const dataLines = block.split('\n').map(l => l.trim()).filter(l => l.startsWith('data:')).map(l => l.slice(5).trim())
                if (dataLines.length) handleData(dataLines.join('\n'))
              }
            }
            buffer += decoder.end()
            const tailLines = buffer.split('\n').map(l => l.trim()).filter(l => l.startsWith('data:')).map(l => l.slice(5).trim())
            if (tailLines.length) handleData(tailLines.join('\n'))
          }
          if (!assistantText.trim() && !reasoningText.trim() && !toolCalls.size) { const e = new Error(`模型 ${model} 返回空回复`); e.status = 502; throw e }
          for (const entry of toolCalls.values()) {
            if (entry.blocked) remember(`[reformed] 安全策略阻止灾难性工具调用 ${entry.name}（${entry.blocked}）`)
            else emitEvent('tool.complete', session.id, { tool_id: entry.id, name: entry.name, args: entry.args, result: '', preview: entry.name })
          }
          usedModel = model; successToolCalls = [...toolCalls.values()]; lastErr = null; break
        } catch (err) {
          lastErr = err
          failedToolCalls = [...toolCalls.values()]
          { const fu = usageNumbers(usage); failedUsage.input += fu.input; failedUsage.output += fu.output; failedUsage.cached += fu.cached; failedUsage.reasoning += fu.reasoning
            const fm = failedByModel[model] || { input: 0, output: 0, cached: 0, reasoning: 0, calls: 0 }
            fm.input += fu.input; fm.output += fu.output; fm.cached += fu.cached; fm.reasoning += fu.reasoning; fm.calls += 1; failedByModel[model] = fm }
          if (imageMode === 'auto' && images.length && !autoImageTextRetried && [400, 415, 422].includes(err?.status) && !assistantText.trim() && !toolCalls.size && !controller.signal.aborted) {
            autoImageTextRetried = true
            messages = applyImages(messages.map(m => Array.isArray(m.content) ? { ...m, content: m.content.find(part => part.type === 'text')?.text || '' } : m), true)
            remember(`[reformed] 图片原图被网关拒绝（${err.status}），auto 模式改文本重试`)
            ai -= 1
            continue
          }
          const netCodes = ['ECONNRESET','ECONNABORTED','ETIMEDOUT','EPIPE','EAI_AGAIN','EHOSTUNREACH','ENETUNREACH','EPROTO','ECONNREFUSED','ENOTFOUND','UND_ERR_SOCKET']
          const retryable = isRetryableStatus(err?.status) || netCodes.includes(err?.code)
          const emitted = Boolean(assistantText.trim() || reasoningText.trim() || toolCalls.size)
          if (!retryable || emitted || ai === attempts.length - 1 || controller.signal.aborted) throw err
          if (err?.retryAfter || err?.status === 429) await new Promise((resolve, reject) => {
            const wait = Math.min(30000, Math.max(300, (err.retryAfter || 0) * 1000))
            const t = setTimeout(resolve, wait)
            controller.signal.addEventListener('abort', () => { clearTimeout(t); reject(new Error('aborted')) }, { once: true })
          })
          remember(`[reformed] 模型 ${model} 失败（${err.message}），切换到 ${attempts[ai + 1]}`)
        }
      }
      }
      if (lastErr) throw lastErr
      // vision 辅助模型只管这一轮带图请求，不顶替会话/全局主模型。
      const usedAuxVision = Boolean(auxVisionModel) && usedModel === auxVisionModel && auxVisionModel !== mainPreferred
      if (!usedAuxVision) session.model = usedModel
      if (state.model === mainPreferred && usedModel !== mainPreferred && !usedAuxVision) { state.model = usedModel; state.config.model = usedModel }
      const auxTitle = await generateAuxTitle(session, assistantText, controller.signal)
      const tu = usageNumbers(auxTitle?.usage)
      const su = usageNumbers(usage)
      const input = su.input + failedUsage.input + tu.input, output = su.output + failedUsage.output + tu.output
      const cached = su.cached + failedUsage.cached + tu.cached, reasoningTokens = su.reasoning + failedUsage.reasoning + tu.reasoning
      session.last_model = usedModel
      session.usage_by_model = Object.assign(Object.create(null), session.usage_by_model || {})
      { const pm = session.usage_by_model[usedModel] || { input: 0, output: 0, cached: 0, reasoning: 0, calls: 0 }
        pm.input += su.input; pm.output += su.output; pm.cached += su.cached; pm.reasoning += su.reasoning; pm.calls += 1
        session.usage_by_model[usedModel] = pm }
      for (const [k, v] of Object.entries(failedByModel)) {
        const pm = session.usage_by_model[k] || { input: 0, output: 0, cached: 0, reasoning: 0, calls: 0 }
        pm.input += v.input; pm.output += v.output; pm.cached += v.cached; pm.reasoning += v.reasoning; pm.calls += v.calls
        session.usage_by_model[k] = pm
      }
      if (auxTitle) {
        const pm = session.usage_by_model[auxTitle.model] || { input: 0, output: 0, cached: 0, reasoning: 0, calls: 0 }
        pm.input += tu.input; pm.output += tu.output; pm.cached += tu.cached; pm.reasoning += tu.reasoning; pm.calls += 1
        session.usage_by_model[auxTitle.model] = pm
      }
      session.usage = { input: (session.usage?.input || 0) + input, output: (session.usage?.output || 0) + output,
        cached: (session.usage?.cached || 0) + cached, reasoning: (session.usage?.reasoning || 0) + reasoningTokens, calls: (session.usage?.calls || 0) + attemptCount + (auxTitle ? 1 : 0) }
      const agg = state.cacheStats || { input: 0, cached: 0, requests: 0 }
      state.cacheStats = { input: agg.input + input, cached: agg.cached + cached, requests: agg.requests + 1, attempts: (agg.attempts || agg.requests || 0) + attemptCount + (auxTitle ? 1 : 0) }
      {
        const blockedNotes = successToolCalls.filter(t => t.blocked).map(t => `[安全策略已阻止工具调用 ${t.name}：${t.blocked}]`)
        const okTools = successToolCalls.filter(t => !t.blocked)
        let replyContent = assistantText.trim() ? assistantText : (okTools.length ? okTools.map(t => `[工具调用 ${t.name}]`).join('\n') : '（仅推理，无正文）')
        if (blockedNotes.length) replyContent = `${replyContent}\n${blockedNotes.join('\n')}`.trim()
        const safeReply = maybeRedact(replyContent)
        const safeReasoning = state.config?.display?.show_reasoning === false ? null : (reasoningText ? maybeRedact(reasoningText) : null)
        session.messages.push({ role: 'assistant', content: safeReply, reasoning_content: safeReasoning, timestamp: nowSec() })
      }
      session.last_active = nowSec()
      if (!session.title) {
        if (auxTitle) session.title = maybeRedact(auxTitle.title)
        else { const f = session.messages.find(m => m.role === 'user'); if (f) session.title = String(f.content).slice(0, 40) }
      }
      saveState()
      emitEvent('message.complete', session.id, { text: assistantText, usage: usageOf(session) })
      emitEvent('session.info', session.id, { ...runtimeInfo(session), running: false })
      remember(`[reformed] 会话 ${session.id} 回复完成（${assistantText.length} 字，模型 ${usedModel}，缓存命中 ${cached}/${input} ${hitRate(cached, input)}%）`)
    } catch (err) {
      const aborted = controller.signal.aborted || err?.name === 'AbortError'
      if (aborted) {
        const abortText = assistantText || failedToolCalls.map(t => `[工具调用 ${t.name} 已中断]`).join('\n')
        if (abortText || reasoningText) {
          const safeAbort = maybeRedact(abortText)
          const safeAbortReasoning = state.config?.display?.show_reasoning === false ? null : (reasoningText ? maybeRedact(reasoningText) : null)
          session.messages.push({ role: 'assistant', content: safeAbort, reasoning_content: safeAbortReasoning, timestamp: nowSec() })
        }
        { const fu = { ...failedUsage }
          session.usage = { input: (session.usage?.input || 0) + fu.input, output: (session.usage?.output || 0) + fu.output, cached: (session.usage?.cached || 0) + fu.cached, reasoning: (session.usage?.reasoning || 0) + fu.reasoning, calls: (session.usage?.calls || 0) + attemptCountOuter }
          session.usage_by_model = Object.assign(Object.create(null), session.usage_by_model || {})
          for (const [k, v] of Object.entries(failedByModel)) { const pm = session.usage_by_model[k] || { input: 0, output: 0, cached: 0, reasoning: 0, calls: 0 }; pm.input += v.input; pm.output += v.output; pm.cached += v.cached; pm.reasoning += v.reasoning; pm.calls += v.calls; session.usage_by_model[k] = pm }
          const agg = state.cacheStats || { input: 0, cached: 0, requests: 0, attempts: 0 }
          state.cacheStats = { input: agg.input + fu.input, cached: agg.cached + fu.cached, requests: agg.requests, attempts: (agg.attempts || 0) + attemptCountOuter } }
        session.last_active = nowSec(); saveState()
        emitEvent('session.info', session.id, { ...runtimeInfo(session), running: false })
        remember(`[reformed] 会话 ${session.id} 已中断`)
      } else {
        for (const entry of failedToolCalls) {
          if (!entry.blocked) emitEvent('tool.complete', session.id, { tool_id: entry.id, name: entry.name, args: entry.args, result: '（已中断）', preview: entry.name })
        }
        const partialText = assistantText || (failedToolCalls.filter(t => !t.blocked).length ? failedToolCalls.filter(t => !t.blocked).map(t => `[工具调用 ${t.name} 已中断]`).join('\n') : '')
        if (partialText || reasoningText) {
          const safePartial = maybeRedact(partialText)
          const safePartialReasoning = state.config?.display?.show_reasoning === false ? null : (reasoningText ? maybeRedact(reasoningText) : null)
          session.messages.push({ role: 'assistant', content: safePartial, reasoning_content: safePartialReasoning, timestamp: nowSec() })
        }
        const fu = failedUsage
        session.usage_by_model = Object.assign(Object.create(null), session.usage_by_model || {})
        for (const [k, v] of Object.entries(failedByModel)) {
          const pm = session.usage_by_model[k] || { input: 0, output: 0, cached: 0, reasoning: 0, calls: 0 }
          pm.input += v.input; pm.output += v.output; pm.cached += v.cached; pm.reasoning += v.reasoning; pm.calls += v.calls
          session.usage_by_model[k] = pm
        }
        if (fu.input || fu.cached || attemptCountOuter) {
          session.usage = { input: (session.usage?.input || 0) + fu.input, output: (session.usage?.output || 0) + fu.output,
            cached: (session.usage?.cached || 0) + fu.cached, reasoning: (session.usage?.reasoning || 0) + fu.reasoning, calls: (session.usage?.calls || 0) + attemptCountOuter }
          const agg = state.cacheStats || { input: 0, cached: 0, requests: 0, attempts: 0 }
          state.cacheStats = { input: agg.input + fu.input, cached: agg.cached + fu.cached, requests: agg.requests, attempts: (agg.attempts || 0) + attemptCountOuter }
        }
        session.last_active = nowSec(); saveState()
        const message = err instanceof Error ? err.message : String(err)
        remember(`[reformed] 会话 ${session.id} 出错：${message}`)
        emitEvent('error', session.id, { message })
        emitEvent('session.info', session.id, { ...runtimeInfo(session), running: false })
      }
    } finally {
      if (inflight.get(session.id) === controller) inflight.delete(session.id)
    }
    void text
  }

  function submitPrompt(params) {
    const session = findSession(params?.session_id) || (params?.session_id ? null : createSession())
    if (!session) throw new Error('会话不存在')
    if (!String(params?.text || '').trim()) throw new Error('消息不能为空')
    if (inflight.has(session.id)) {
      return { ok: false, status: 'busy', session_id: session.id, error: '该会话正在回复中，请等它结束或先中断。' }
    }
    const text = String(params?.text || '')
    if (typeof params?.truncate_before_user_ordinal === 'number') {
      let ordinal = -1
      const cut = session.messages.findIndex(m => {
        if (m.role !== 'user') return false
        ordinal += 1
        return ordinal === params.truncate_before_user_ordinal
      })
      if (cut >= 0) session.messages = session.messages.slice(0, cut)
    }
    session.messages.push({ role: 'user', content: maybeRedact(text), timestamp: nowSec() })
    session.last_active = nowSec()
    saveState()
    // 立即确认，流式事件随后推送（渲染层 RPC 超时只有 30 秒，不能等整轮回复）。
    void runChat(session, text)
    return { ok: true, status: 'started', session_id: session.id }
  }

  // ----- JSON-RPC -----
  async function handleRpc(method, params = {}) {
    switch (method) {
      case 'setup.status': {
        const gw = gateway()
        return { provider_configured: Boolean(gw.v1) }
      }
      case 'setup.runtime_check': {
        const probe = await probeGateway()
        return probe.ok ? { ok: true } : { ok: false, error: probe.error }
      }
      case 'session.create': {
        const session = createSession({
          cwd: typeof params.cwd === 'string' ? params.cwd : '',
          title: typeof params.title === 'string' ? params.title : null,
          messages: Array.isArray(params.messages) ? params.messages : []
        })
        return {
          session_id: session.id,
          stored_session_id: session.id,
          message_count: session.messages.length,
          messages: publicMessages(session),
          info: runtimeInfo(session)
        }
      }
      case 'session.resume': {
        const session = findSession(params.session_id)
        if (!session) throw new Error('会话不存在')
        return {
          session_id: session.id,
          resumed: session.id,
          message_count: session.messages.length,
          messages: publicMessages(session),
          info: runtimeInfo(session)
        }
      }
      case 'session.close':
      case 'session.interrupt': {
        if (!findSession(params.session_id)) throw new Error('会话不存在')
        const controller = inflight.get(params.session_id)
        if (controller) controller.abort()
        return { ok: true }
      }
      case 'session.usage': {
        const s = findSession(params.session_id)
        if (!s) throw new Error('会话不存在')
        return usageOf(s)
      }
      case 'session.cwd.set': {
        const session = findSession(params.session_id)
        if (!session) throw new Error('会话不存在')
        if (typeof params.cwd !== 'string') throw new Error('cwd 必须是字符串')
        session.cwd = params.cwd || null
        saveState()
        return { ...runtimeInfo(session), cwd: params.cwd, branch: '' }
      }
      case 'prompt.submit':
        return submitPrompt(params)
      case 'model.options': {
        return modelOptions()
      }
      case 'config.get': {
        if (params.key === 'project') return { cwd: String(params.cwd || ''), branch: '' }
        return { config: state.config }
      }
      case 'commands.catalog':
        return { pairs: SLASH_CATALOG, categories: [{ name: '桌面命令', pairs: SLASH_CATALOG }], skill_count: 0 }
      case 'complete.slash': {
        const text = String(params.text || '/')
        const items = SLASH_CATALOG.filter(([cmd]) => cmd.startsWith(text)).map(([cmd, meta]) => ({
          text: cmd,
          display: cmd,
          meta
        }))
        return { items }
      }
      case 'complete.path':
        return { items: [] }
      case 'image.attach': {
        const session = findSession(params.session_id)
        if (!session) throw new Error('会话不存在')
        const filePath = typeof params.path === 'string' ? params.path : ''
        const mimeByExt = { '.png': 'image/png', '.jpg': 'image/jpeg', '.jpeg': 'image/jpeg', '.gif': 'image/gif', '.webp': 'image/webp', '.bmp': 'image/bmp' }
        const mime = mimeByExt[path.extname(filePath).toLowerCase()]
        if (!mime) return { attached: false, message: '只支持 png/jpg/gif/webp/bmp 图片附件' }
        let buffer
        try { buffer = fs.readFileSync(filePath) } catch { return { attached: false, message: '读不到图片文件' } }
        if (!buffer.length || buffer.length > 10 * 1024 * 1024) return { attached: false, message: '图片为空或超过 10MB' }
        const list = pendingImages.get(session.id) || []
        list.push({ name: path.basename(filePath), dataUrl: `data:${mime};base64,${buffer.toString('base64')}` })
        pendingImages.set(session.id, list)
        return { attached: true, path: filePath, count: list.length }
      }
      case 'image.detach': {
        const list = pendingImages.get(params.session_id) || []
        pendingImages.delete(params.session_id)
        return { detached: list.length > 0, count: list.length }
      }
      case 'clarify.respond':
        throw new Error(UNSUPPORTED)
      case 'preview.restart':
        throw new Error(UNSUPPORTED)
      case 'reload.mcp':
        throw new Error(UNSUPPORTED)
      case 'reload.env':
        modelsCache = { at: 0, key: '', models: [] }
        probeCache = { at: 0, key: '', ok: false, error: '' }
        return { ok: true }
      case 'slash.exec':
        return slashExec(params)
      case 'command.dispatch':
        throw new Error(`/${String(params.name || '')}：${UNSUPPORTED}`)
      default:
        throw new Error(`未知方法：${method}`)
    }
  }

  async function slashExec(params) {
    const session = findSession(params.session_id)
    const command = String(params.command || '').trim().replace(/^\/+/, '')
    const [name, ...rest] = command.split(/\s+/)
    const arg = rest.join(' ')
    switch ((name || '').toLowerCase()) {
      case 'model': {
        // 渲染层切模型走 slash.exec：/model <id> --provider <slug> [--global]
        const model = (rest.find(a => !a.startsWith('--')) || '').trim()
        const isGlobal = rest.includes('--global')
        if (model && isBanned(model)) return { output: `模型 ${model} 已禁用，未切换。` }
        if (model) {
          try { const ms = await availableModelIds(); if (!ms.includes(model)) return { output: `网关没有模型 ${model}，未切换。` } }
          catch { return { output: '无法验证模型（网关不可达），未切换。' } }
        }
        if (model) {
          if (session && !isGlobal) session.model = model
          if (isGlobal || !session) { state.model = model; state.config.model = model; state.moa = { preset: '' } }
          if (session && isGlobal) session.model = model
          saveState()
          emitEvent('session.info', session?.id, {
            model,
            provider: PROVIDER_SLUG,
            running: session ? inflight.has(session.id) : false
          })
        }
        return { output: model ? `已切换模型：${model}` : `当前模型：${session?.model || state.model || '（未选）'}` }
      }
      case 'status': {
        const gw = gateway()
        const probe = await probeGateway()
        return {
          output: [
            `网关：${redactUrl(gw.url) || '（未配置）'}（${probe.ok ? '可达' : `不可达：${probe.error}`}）`,
            `模型：${session?.model || state.model || '（未选）'}`,
            `会话消息：${session?.messages.length ?? 0} 条`
          ].join('\n')
        }
      }
      case 'usage':
      case 'cache': {
        const u = usageOf(session)
        return { output: `本会话用量：输入 ${u.input} / 输出 ${u.output} / 合计 ${u.total} tokens，共 ${u.calls} 次调用。缓存命中 ${u.cached_tokens}/${u.input}（${u.cache_hit_rate_percent}%）；累计命中 ${u.aggregate_cached_tokens}/${u.aggregate_input_tokens}（${u.aggregate_cache_hit_rate_percent}%，${u.aggregate_requests} 次请求）。` }
      }
      case 'title': {
        if (session && arg) {
          session.title = arg
          saveState()
          return { output: `已重命名为：${arg}` }
        }
        return { output: `当前标题：${session?.title || '（无）'}` }
      }
      case 'undo': {
        if (!session) return { output: '没有可撤销的内容。' }
        let removed = 0
        while (session.messages.length && removed < 2) {
          const last = session.messages[session.messages.length - 1]
          session.messages.pop()
          removed += 1
          if (last.role === 'user') break
        }
        saveState()
        return { output: removed ? '已撤销最后一轮问答（刷新会话可见）。' : '没有可撤销的内容。' }
      }
      case 'agents': {
        const running = [...inflight.keys()]
        return { output: running.length ? `正在运行的会话：${running.join('、')}` : '当前没有正在运行的会话。' }
      }
      case 'compress':
        return { output: (Number(state.config?.model_context_length) || 0) > 0
          ? `已设上下文上限 ${state.config.model_context_length} tokens：发送前自动丢弃最早的历史消息，不做摘要压缩。`
          : '未设上下文上限（设置 → 模型 → 上下文窗口，0 = 不限），完整历史随每轮请求发送。' }
      default:
        throw new Error(`/${name}：${UNSUPPORTED}`)
    }
  }

  async function modelOptions() {
    let models = []
    let warning
    try {
      models = await fetchModels()
    } catch (err) {
      warning = err.message
    }
    models = models.filter(m => !isBanned(m))
    if (!models.length) {
      // 网关列表加载失败/为空时也给出内置模型链兜底选项（界面始终有可展示的模型列表）。
      models = MODEL_CHAIN.slice()
      if (!warning) warning = '网关没有返回模型列表，已显示内置模型链兜底选项'
    }
    models = [...MODEL_CHAIN.filter(m => models.includes(m)), ...models.filter(m => !MODEL_CHAIN.includes(m))]
    for (const id of customModelIds()) if (!models.includes(id)) models.push(id)
    const current = String(state.model || '').trim()
    const model = (current && !isBanned(current) && (models.includes(current) || warning) ? current : '') || models[0] || ''
    return {
      model,
      provider: PROVIDER_SLUG,
      favorites: Array.isArray(state.favorites) ? state.favorites.slice() : [],
      custom_models: Array.isArray(state.customModels) ? state.customModels.map(c => ({ ...c })) : [],
      moa: { preset: state.moa?.preset || '', presets: Object.entries(MOA_PRESETS).map(([id, p]) => ({ id, label: p.label, models: p.models.slice() })) },
      providers: [
        {
          slug: PROVIDER_SLUG,
          name: PROVIDER_NAME,
          is_current: true,
          models,
          total_models: models.length,
          ...(warning ? { warning } : {})
        }
      ]
    }
  }

  function messagingFieldValue(key) {
    return typeof state.env[key] === 'string' ? state.env[key] : ''
  }

  function messagingPlatformInfo(platform) {
    const entry = isRecord(state.messaging) && isRecord(state.messaging[platform.id]) ? state.messaging[platform.id] : null
    const enabled = entry?.enabled === true
    const configured = platform.env_vars.filter(field => field.required).every(field => messagingFieldValue(field.key).trim())
    return {
      id: platform.id,
      name: platform.name,
      description: platform.description,
      docs_url: platform.docs_url,
      env_vars: platform.env_vars.map(field => {
        const value = messagingFieldValue(field.key)
        return {
          ...field,
          is_set: Boolean(value),
          redacted_value: Boolean(value) ? redactMessagingValue(value) : null
        }
      }),
      configured,
      enabled,
      gateway_running: Boolean(gateway().url),
      state: !enabled ? 'disabled' : (!configured ? 'not_configured' : 'pending_restart'),
      error_message: null,
      home_channel: null,
      updated_at: entry?.updated_at || null
    }
  }

  function sanitizeMessagingError(text, secret) {
    let out = typeof text === 'string' ? text : ''
    if (secret) out = out.split(String(secret)).join('••••')
    out = out.replace(/bot\d+:[A-Za-z0-9_-]+/g, 'bot••••')
    return out.slice(0, 160)
  }

  async function testMessagingPlatform(platform) {
    const missing = platform.env_vars
      .filter(field => field.required && !messagingFieldValue(field.key).trim())
      .map(field => field.key)
    if (missing.length) {
      return { ok: false, message: `尚未配置：请先填写必填项（${missing.join('、')}）`, state: 'not_configured' }
    }
    try {
      if (platform.id === 'telegram') {
        const token = messagingFieldValue('TELEGRAM_BOT_TOKEN').trim()
        const res = await httpRequestJson(`https://api.telegram.org/bot${token}/getMe`, { timeoutMs: 10000 })
        if (res.json?.ok === true) {
          const username = typeof res.json.result?.username === 'string' ? res.json.result.username : ''
          return { ok: true, message: username ? `Telegram 机器人 @${username} 验证成功` : 'Telegram 机器人验证成功', state: 'pending_restart' }
        }
        const desc = sanitizeMessagingError(res.json?.description, token)
        return { ok: false, message: `Telegram 验证失败（HTTP ${res.status}）${desc ? `：${desc}` : ''}`, state: null }
      }
      if (platform.id === 'discord') {
        const token = messagingFieldValue('DISCORD_BOT_TOKEN').trim()
        const res = await httpRequestJson('https://discord.com/api/v10/users/@me', {
          headers: { Authorization: `Bot ${token}` },
          timeoutMs: 10000
        })
        if (res.status >= 200 && res.status < 300 && isRecord(res.json) && (res.json.id || res.json.username)) {
          const username = typeof res.json.username === 'string' ? res.json.username : ''
          return { ok: true, message: username ? `Discord 机器人 ${username} 验证成功` : 'Discord 机器人验证成功', state: 'pending_restart' }
        }
        const desc = sanitizeMessagingError(res.json?.message, token)
        return { ok: false, message: `Discord 验证失败（HTTP ${res.status}）${desc ? `：${desc}` : ''}`, state: null }
      }
      if (platform.id === 'slack') {
        const token = messagingFieldValue('SLACK_BOT_TOKEN').trim()
        const res = await httpRequestJson('https://slack.com/api/auth.test', {
          method: 'POST',
          headers: { Authorization: `Bearer ${token}` },
          timeoutMs: 10000
        })
        if (res.json?.ok === true) {
          const team = typeof res.json.team === 'string' ? res.json.team : ''
          return { ok: true, message: team ? `Slack 工作区「${team}」验证成功` : 'Slack 验证成功', state: 'pending_restart' }
        }
        const err = sanitizeMessagingError(res.json?.error, token)
        return { ok: false, message: `Slack 验证失败（HTTP ${res.status}）${err ? `：${err}` : ''}`, state: null }
      }
      return { ok: true, message: '凭证已保存，重启网关后连接（桌面端不直接运行该平台）', state: 'pending_restart' }
    } catch {
      // 网络错误统一文案，绝不回显请求 URL/Token。
      return { ok: false, message: `${platform.name} 连接失败：网络不可达或请求超时`, state: null }
    }
  }

  // ----- REST -----
  async function handleApi(method, pathname, query, body) {
    const seg = pathname.split('/').filter(Boolean).map(decodeURIComponent)
    const route = `/${seg.join('/')}`
    const gw = gateway()

    if (route === '/api/status' && method === 'GET') {
      const probe = gw.v1 ? await probeGateway() : { ok: false, error: NO_GATEWAY }
      return {
        version,
        release_date: '',
        config_version: 1,
        latest_config_version: 1,
        config_path: path.join(dataDir, 'state.json'),
        env_path: path.join(dataDir, 'state.json'),
        hermes_home: dataDir,
        active_sessions: inflight.size,
        gateway_running: probe.ok,
        gateway_pid: process.pid,
        gateway_state: probe.ok ? 'running' : 'unreachable',
        gateway_exit_reason: probe.ok ? null : probe.error,
        gateway_health_url: gw.v1 ? `${gw.v1}/models` : null,
        gateway_updated_at: new Date().toISOString(),
        gateway_platforms: Object.fromEntries(
          MESSAGING_PLATFORMS
            .map(platform => messagingPlatformInfo(platform))
            .filter(info => info.enabled)
            .map(info => [info.id, { state: info.state, updated_at: info.updated_at || new Date().toISOString(), error_message: info.error_message || null }])
        )
      }
    }

    if (route === '/api/sessions' && method === 'GET') {
      const limit = Math.max(1, Number(query.get('limit')) || 40)
      const offset = Math.max(0, Number(query.get('offset')) || 0)
      const minMessages = Math.max(0, Number(query.get('min_messages')) || 0)
      const all = [...state.sessions]
        .filter(s => s.messages.length >= minMessages)
        .sort((a, b) => b.last_active - a.last_active)
      return { sessions: all.slice(offset, offset + limit).map(sessionInfo), total: all.length, limit, offset }
    }
    if (route === '/api/sessions' && method === 'POST') {
      const session = createSession({ cwd: body?.cwd || '', title: body?.title || null })
      return sessionInfo(session)
    }
    if (route === '/api/sessions/search' && method === 'GET') {
      const q = String(query.get('q') || '').toLowerCase()
      const results = []
      if (q) {
        for (const s of state.sessions) {
          for (const m of s.messages) {
            const content = String(m.content || '')
            const idx = content.toLowerCase().indexOf(q)
            if (idx >= 0) {
              results.push({
                session_id: s.id,
                snippet: content.slice(Math.max(0, idx - 40), idx + q.length + 80),
                role: m.role,
                source: 'desktop',
                model: s.model || null,
                session_started: s.started_at
              })
              break
            }
          }
          if ((s.title || '').toLowerCase().includes(q) && !results.some(r => r.session_id === s.id)) {
            results.push({
              session_id: s.id,
              snippet: s.title,
              role: null,
              source: 'desktop',
              model: s.model || null,
              session_started: s.started_at
            })
          }
        }
      }
      return { results }
    }
    if (seg[0] === 'api' && seg[1] === 'sessions' && seg[2]) {
      const session = findSession(seg[2])
      if (seg[3] === 'messages' && method === 'GET') {
        if (!session) return { ok: false, error: '会话不存在', session_id: seg[2], messages: [] }
        return { session_id: seg[2], messages: publicMessages(session) }
      }
      if (!seg[3] && method === 'DELETE') {
        if (!session) return { ok: false, error: '会话不存在' }
        state.sessions = state.sessions.filter(s => s.id !== seg[2])
        const controller = inflight.get(seg[2])
        if (controller) controller.abort()
        saveState()
        return { ok: true }
      }
      if (!seg[3] && method === 'PATCH') {
        if (!session) return { ok: false, error: '会话不存在' }
        if (typeof body?.title !== 'string') return { ok: false, error: 'title 必须是字符串' }
        session.title = body.title
        saveState()
        return { ok: true, title: body.title }
      }
    }

    if (route === '/api/model/info' && method === 'GET') {
      return { model: await currentModel(), provider: PROVIDER_SLUG }
    }
    if (route === '/api/model/options' && method === 'GET') return modelOptions()
    if (route === '/api/model/refresh' && (method === 'POST' || method === 'GET')) {
      modelsCache = { at: 0, key: '', models: [] }
      probeCache = { at: 0, key: '', ok: false, error: '' }
      let gatewayModels = null
      let refreshError = null
      try { gatewayModels = await fetchModels(true) } catch (err) { refreshError = err instanceof Error ? err.message : String(err) }
      const options = await modelOptions()
      return { ok: true, ...options, ...(gatewayModels ? { gateway_models: gatewayModels } : {}), ...(refreshError ? { refresh_error: refreshError } : {}) }
    }
    if (route === '/api/model/favorite' && (method === 'PUT' || method === 'POST')) {
      const model = typeof body?.model === 'string' ? body.model.trim().slice(0, 128) : ''
      if (!model) return { ok: false, error: '模型不能为空', favorites: state.favorites.slice() }
      if (isBanned(model)) return { ok: false, error: `模型 ${model} 已禁用`, favorites: state.favorites.slice() }
      if (typeof body?.favorite !== 'boolean') return { ok: false, error: 'favorite 必须是布尔值', favorites: state.favorites.slice() }
      const next = new Set(Array.isArray(state.favorites) ? state.favorites : [])
      if (body.favorite) next.add(model)
      else next.delete(model)
      state.favorites = sanitizeFavorites([...next])
      saveState()
      return { ok: true, model, favorite: body.favorite, favorites: state.favorites.slice() }
    }
    if (route === '/api/model/moa' && (method === 'PUT' || method === 'POST')) {
      const preset = typeof body?.preset === 'string' ? body.preset.trim() : ''
      if (preset && !MOA_PRESET_IDS.includes(preset)) return { ok: false, error: `未知 MoA 预设：${preset}`, moa: state.moa }
      state.moa = sanitizeMoa({ preset })
      saveState()
      return { ok: true, moa: { ...state.moa }, presets: Object.entries(MOA_PRESETS).map(([id, p]) => ({ id, label: p.label, models: p.models.slice() })) }
    }
    if (route === '/api/model/custom' && method === 'GET') {
      return { custom_models: state.customModels.map(c => ({ ...c })) }
    }
    if (route === '/api/model/custom' && (method === 'POST' || method === 'PUT')) {
      const id = typeof body?.id === 'string' ? body.id.trim().slice(0, 128) : ''
      if (!id) return { ok: false, error: '模型 ID 不能为空', custom_models: state.customModels.map(c => ({ ...c })) }
      if (!/^[A-Za-z0-9._:\/-]{1,128}$/.test(id)) return { ok: false, error: '模型 ID 含不支持的字符', custom_models: state.customModels.map(c => ({ ...c })) }
      if (isBanned(id)) return { ok: false, error: `模型 ${id} 已禁用`, custom_models: state.customModels.map(c => ({ ...c })) }
      const name = typeof body?.name === 'string' ? body.name.trim().slice(0, 120) : ''
      const existing = state.customModels.find(c => c.id === id)
      if (existing) existing.name = name || id
      else if (state.customModels.length < 200) state.customModels.push({ id, name: name || id })
      else return { ok: false, error: '自定义模型数量已达上限（200）', custom_models: state.customModels.map(c => ({ ...c })) }
      saveState()
      return { ok: true, model: id, custom_models: state.customModels.map(c => ({ ...c })) }
    }
    if (seg[0] === 'api' && seg[1] === 'model' && seg[2] === 'custom' && seg[3] && (method === 'DELETE' || method === 'PUT')) {
      if (seg.length > 4) {
        return { ok: false, error: '自定义模型路径包含多余段', custom_models: state.customModels.map(c => ({ ...c })) }
      }
      // pathname 分段时已 decodeURIComponent 过一次；这里直接用 seg[3]，
      // 绝不再解一次码，且 %2F 编码的斜杠模型 ID 能正确匹配。
      const id = seg[3]
      const idx = state.customModels.findIndex(c => c.id === id)
      if (idx < 0) return { ok: false, error: '自定义模型不存在', custom_models: state.customModels.map(c => ({ ...c })) }
      if (method === 'DELETE') {
        state.customModels.splice(idx, 1)
        state.favorites = state.favorites.filter(f => f !== id)
        saveState()
        return { ok: true, deleted: id, custom_models: state.customModels.map(c => ({ ...c })), favorites: state.favorites.slice() }
      }
      const name = typeof body?.name === 'string' ? body.name.trim().slice(0, 120) : ''
      state.customModels[idx].name = name || id
      saveState()
      return { ok: true, model: id, custom_models: state.customModels.map(c => ({ ...c })) }
    }
    if (route === '/api/model/custom' && method === 'DELETE') {
      const id = typeof body?.id === 'string' ? body.id.trim() : ''
      if (!id) return { ok: false, error: '模型 ID 不能为空', custom_models: state.customModels.map(c => ({ ...c })) }
      const idx = state.customModels.findIndex(c => c.id === id)
      if (idx < 0) return { ok: false, error: '自定义模型不存在', custom_models: state.customModels.map(c => ({ ...c })) }
      state.customModels.splice(idx, 1)
      state.favorites = state.favorites.filter(f => f !== id)
      saveState()
      return { ok: true, deleted: id, custom_models: state.customModels.map(c => ({ ...c })), favorites: state.favorites.slice() }
    }
    if (route === '/api/backup/export' && method === 'GET') {
      return backupExport()
    }
    if (route === '/api/backup/import' && method === 'POST') {
      return importBackup(body)
    }
    if (route === '/api/migration/status' && method === 'GET') {
      return migrationStatus()
    }
    if (route === '/api/model/recommended-default' && method === 'GET') {
      return { provider: query.get('provider') || PROVIDER_SLUG, model: await currentModel(), free_tier: null }
    }
    if (route === '/api/model/auxiliary' && method === 'GET') {
      return { main: { model: await currentModel(), provider: PROVIDER_SLUG }, tasks: Object.entries(isRecord(state.auxiliaryModels) ? state.auxiliaryModels : {}).map(([task, model]) => ({ task, model, provider: PROVIDER_SLUG })) }
    }
    if (route === '/api/model/set' && method === 'POST') {
      const model = typeof body?.model === 'string' ? body.model.trim() : ''
      if (body?.scope !== undefined && typeof body.scope !== 'string') return { ok: false, provider: PROVIDER_SLUG, model: state.model || '', scope: 'main', error: 'scope 不合法' }
      const scope = typeof body?.scope === 'string' ? body.scope : 'main'
      if (scope === 'auxiliary' && ['__proto__','constructor','prototype'].includes(body?.task)) return { ok: false, provider: PROVIDER_SLUG, model: state.model || '', scope, error: 'task 不合法' }
      if (!['main','auxiliary'].includes(scope)) return { ok: false, provider: PROVIDER_SLUG, model: state.model || '', scope, error: 'scope 不合法' }
      if (body?.provider && body.provider !== PROVIDER_SLUG) return { ok: false, provider: PROVIDER_SLUG, model: state.model || '', scope, error: 'provider 不合法' }
      // __reset__ 真清空全部辅助分配（不校验模型/网关，重置不该被网关状态挡住）。
      if (scope === 'auxiliary' && body?.task === '__reset__') {
        state.auxiliaryModels = {}
        saveState()
        return { ok: true, provider: PROVIDER_SLUG, model: state.model || '', scope }
      }
      if (scope === 'auxiliary' && !AUX_TASKS.includes(body?.task)) {
        return { ok: false, provider: PROVIDER_SLUG, model: state.model || '', scope, error: `当前网关模式不支持辅助任务「${String(body?.task || '')}」（仅 vision / title_generation 有真消费方）` }
      }
      if (!model) return { ok: false, provider: PROVIDER_SLUG, model: state.model || '', scope, error: '模型不能为空' }
      if (isBanned(model)) return { ok: false, provider: PROVIDER_SLUG, model: state.model || '', scope, error: `模型 ${model} 已禁用` }
      try {
        const modelList = await availableModelIds()
        if (!modelList.includes(model)) return { ok: false, provider: PROVIDER_SLUG, model: state.model || '', scope, error: `网关没有模型 ${model}` }
      } catch { return { ok: false, provider: PROVIDER_SLUG, model: state.model || '', scope, error: '无法验证模型（网关不可达）' } }
      if (scope === 'auxiliary') {
        state.auxiliaryModels = isRecord(state.auxiliaryModels) ? state.auxiliaryModels : {}
        state.auxiliaryModels[body.task] = model
      } else {
        state.model = model
        state.config.model = model
        state.moa = { preset: '' }
      }
      saveState()
      emitEvent('session.info', undefined, { model: state.model, provider: PROVIDER_SLUG })
      return { ok: true, provider: PROVIDER_SLUG, model, scope }
    }

    if (route === '/api/config' && method === 'GET') return state.config
    if (route === '/api/config' && method === 'PUT') {
      if (!isRecord(body?.config) || !Object.keys(body.config).length) return { ok: false, error: 'config 必须是非空对象' }
      if (typeof body.config.model === 'string' && body.config.model && !isBanned(body.config.model)) {
        try { const ms = await availableModelIds(); if (!ms.includes(body.config.model)) return { ok: false, error: `网关没有模型 ${body.config.model}` } }
        catch { return { ok: false, error: '无法验证模型（网关不可达）' } }
      }
      if (isRecord(body?.config)) {
        const strip = (tpl, val) => {
          if (!isRecord(tpl) || !isRecord(val)) return val
          return Object.fromEntries(Object.entries(val).filter(([k]) => k in tpl).map(([k, v]) => [k, strip(tpl[k], v)]))
        }
        const incoming = { ...strip(DEFAULT_CONFIG, body.config) }
        if (isRecord(body.config.mcp_servers)) incoming.mcp_servers = body.config.mcp_servers
        else delete incoming.mcp_servers
        if (typeof body.config.model === 'string') incoming.model = body.config.model
        if (body.config.model_context_length !== undefined) incoming.model_context_length = body.config.model_context_length
        state.config = sanitizeConfig(deepMerge(deepMerge(structuredClone(DEFAULT_CONFIG), state.config), incoming))
        if (isRecord(incoming.mcp_servers)) state.config.mcp_servers = sanitizeConfig({ ...state.config, mcp_servers: incoming.mcp_servers }).mcp_servers
        if (state.config.model && !isBanned(state.config.model)) state.model = state.config.model
        else state.config.model = state.model || ''
        if (typeof body.config.model === 'string' && body.config.model) state.moa = { preset: '' }
        if (Array.isArray(incoming.toolsets)) {
          state.toolsetState = isRecord(state.toolsetState) ? state.toolsetState : {}
          for (const entry of TOOLSET_CATALOG) state.toolsetState[entry.name] = incoming.toolsets.includes(entry.name)
        }
        if (state.config.security?.redact_secrets !== false) {
          for (const session of state.sessions) redactSessionInPlace(session)
          for (let i = 0; i < logLines.length; i += 1) logLines[i] = redactSecretsText(logLines[i])
        }
        saveState()
      }
      return { ok: true }
    }
    if (route === '/api/config/defaults' && method === 'GET') return structuredClone(DEFAULT_CONFIG)
    if (route === '/api/config/schema' && method === 'GET') return CONFIG_SCHEMA

    if (route === '/api/env' && method === 'GET') {
      const out = {}
      for (const [key, value] of Object.entries(state.env)) {
        out[key] = {
          advanced: false,
          category: 'provider',
          description: '仅本机加密保存（系统安全存储），新建终端时注入环境变量',
          is_password: true,
          is_set: Boolean(value),
          redacted_value: value ? '••••' : null,
          tools: [],
          url: null
        }
      }
      return out
    }
    if (route === '/api/env' && method === 'PUT') {
      if (typeof body?.key !== 'string' || !body.key || typeof body?.value !== 'string') return { ok: false, error: 'key/value 必须是字符串' }
      if (!/^[A-Za-z_][A-Za-z0-9_]*$/.test(body.key)) return { ok: false, error: '该键名不允许（须为合法环境变量名）' }
      if (body.value) {
        // 先验加密可用再存：安全存储不可用时明确失败，绝不落明文。
        try { secretCodec.encrypt(body.value) } catch (err) { return { ok: false, error: `本机安全存储不可用，密钥未保存：${err.message}` } }
      }
      state.env[body.key] = body.value
      saveState()
      return { ok: true }
    }
    if (route === '/api/env' && method === 'DELETE') {
      if (typeof body?.key !== 'string' || !body.key) return { ok: false, error: 'key 必须是字符串' }
      if (!Object.prototype.hasOwnProperty.call(state.env, body.key)) return { ok: false, error: '该键不存在' }
      delete state.env[body.key]
      saveState()
      return { ok: true }
    }
    if (route === '/api/env/reveal' && method === 'POST') {
      const key = typeof body?.key === 'string' ? body.key : ''
      if (!key || !Object.prototype.hasOwnProperty.call(state.env, key)) return { ok: false, key, value: '', error: '该键不存在' }
      return { key, value: typeof state.env[key] === 'string' ? state.env[key] : '' }
    }
    if (route === '/api/providers/validate' && method === 'POST') {
      const value = typeof body?.value === 'string' ? body.value : ''
      if (!value) return { ok: false, reachable: false, message: '密钥不能为空' }
      const gw = gateway()
      if (!gw.v1) return { ok: false, reachable: false, message: '未配置网关地址' }
      try {
        const ctrl = new AbortController(); const t = setTimeout(() => ctrl.abort(), 10000)
        const res = await fetch(`${gw.v1}/models`, { headers: { Authorization: `Bearer ${value}` }, signal: ctrl.signal })
        clearTimeout(t)
        return res.ok
          ? { ok: true, reachable: true, message: '密钥校验通过' }
          : { ok: false, reachable: true, message: `校验失败（HTTP ${res.status}）` }
      } catch (e) {
        return { ok: false, reachable: false, message: e instanceof Error ? e.message : String(e) }
      }
    }
    if (route === '/api/providers/oauth' && method === 'GET') {
      // 如实列出官方支持的 OAuth 提供方，但状态明确标注当前网关模式不支持 OAuth 登录。
      return {
        providers: OAUTH_PROVIDER_CATALOG.map(p => ({
          ...p,
          status: {
            logged_in: false,
            source: null,
            source_label: null,
            last_refresh: null,
            expires_at: null,
            has_refresh_token: false,
            error: `${UNSUPPORTED}（OAuth 登录）；请在「设置 → 网关」填写网关地址与令牌。`
          }
        }))
      }
    }
    if (seg[0] === 'api' && seg[1] === 'providers' && seg[2] === 'oauth') {
      if (seg[4] === 'poll') {
        return { ok: false, session_id: seg[5] || '', status: 'error', error_message: `${UNSUPPORTED}（OAuth 登录）`, error: `${UNSUPPORTED}（OAuth 登录）` }
      }
      if (seg[4] === 'submit') return { ok: false, status: 'error', message: `${UNSUPPORTED}（OAuth 登录）`, error: `${UNSUPPORTED}（OAuth 登录）` }
      if (method === 'DELETE') return { ok: false, error: `${UNSUPPORTED}（OAuth 登录）` }
      throw new Error(`${UNSUPPORTED}（OAuth 登录）`)
    }

    if (route === '/api/skills' && method === 'GET') {
      return state.skills.map(skillInfo)
    }
    if (route === '/api/skills/toggle' && method === 'PUT') {
      const name = typeof body?.name === 'string' ? body.name.trim() : ''
      if (!name) return { ok: false, name: '', enabled: false, error: '技能名不能为空' }
      if (typeof body?.enabled !== 'boolean') return { ok: false, name, enabled: false, error: 'enabled 必须是布尔值' }
      const skill = state.skills.find(s => s.name === name)
      if (!skill) return { ok: false, name, enabled: false, error: `未知技能：${name}` }
      skill.enabled = body.enabled
      saveState()
      return { ok: true, name, enabled: skill.enabled }
    }
    if (route === '/api/tools/toolsets' && method === 'GET') return toolsetList()
    if (seg[0] === 'api' && seg[1] === 'tools' && seg[2] === 'toolsets' && seg[3]) {
      const entry = TOOLSET_CATALOG.find(t => t.name === seg[3])
      if (seg[4] === 'config') {
        if (!entry) return { ok: false, name: seg[3], has_category: false, providers: [], error: `未知工具集：${seg[3]}` }
        return { name: seg[3], has_category: false, providers: [] }
      }
      if (seg[4] === 'provider') {
        return { ok: false, name: seg[3], provider: '', error: '当前网关模式仅保存工具集启用状态，不支持切换提供方' }
      }
      if (!entry) return { ok: false, name: seg[3], enabled: false, error: `未知工具集：${seg[3]}` }
      if (method === 'PUT') {
        if (typeof body?.enabled !== 'boolean') return { ok: false, name: seg[3], enabled: false, error: 'enabled 必须是布尔值' }
        state.toolsetState = isRecord(state.toolsetState) ? state.toolsetState : {}
        state.toolsetState[seg[3]] = body.enabled
        syncToolsetsToConfig()
        saveState()
        return { ok: true, name: seg[3], enabled: body.enabled }
      }
      const info = toolsetInfo(entry)
      return { ok: false, name: seg[3], ...info, error: '不支持的操作' }
    }

    if (seg[0] === 'api' && seg[1] === 'messaging' && seg[2] === 'platforms') {
      if (!seg[3] && method === 'GET') {
        return { platforms: MESSAGING_PLATFORMS.map(messagingPlatformInfo) }
      }
      if (seg[3] && seg[4] === 'test' && method === 'POST') {
        const platform = findMessagingPlatform(seg[3])
        if (!platform) return { ok: false, message: `未知消息平台：${seg[3]}`, state: null }
        return await testMessagingPlatform(platform)
      }
      if (seg[3] && !seg[4] && method === 'PUT') {
        const platform = findMessagingPlatform(seg[3])
        if (!platform) return { ok: false, error: `未知消息平台：${seg[3]}` }
        if (!isRecord(body)) return { ok: false, error: '请求体必须是对象' }
        if (body.enabled !== undefined && typeof body.enabled !== 'boolean') {
          return { ok: false, error: 'enabled 必须是布尔值' }
        }
        const knownKeys = new Set(platform.env_vars.map(field => field.key))
        const toSet = []
        if (body.env !== undefined) {
          if (!isRecord(body.env)) return { ok: false, error: 'env 必须是对象' }
          for (const [key, raw] of Object.entries(body.env)) {
            if (!knownKeys.has(key)) return { ok: false, error: `${key} 不属于 ${platform.id} 平台的配置项` }
            if (typeof raw !== 'string') return { ok: false, error: `${key} 的值必须是字符串` }
            const value = raw.trim()
            // 空串忽略（清除请走 clear_env），避免误把已保存凭证覆盖为空。
            if (!value) continue
            toSet.push([key, value])
          }
        }
        const toClear = []
        if (body.clear_env !== undefined) {
          if (!Array.isArray(body.clear_env)) return { ok: false, error: 'clear_env 必须是数组' }
          for (const key of body.clear_env) {
            if (typeof key !== 'string' || !key) return { ok: false, error: 'clear_env 只能包含键名字符串' }
            if (!knownKeys.has(key)) return { ok: false, error: `${key} 不属于 ${platform.id} 平台的配置项` }
            if (!toClear.includes(key)) toClear.push(key)
          }
        }
        // 先验证本机安全存储可用，失败就不落任何改动，绝不保存明文。
        for (const [, value] of toSet) {
          try { secretCodec.encrypt(value) } catch (err) {
            return { ok: false, error: `本机安全存储不可用，密钥未保存：${err.message}` }
          }
        }
        for (const [key, value] of toSet) state.env[key] = value
        for (const key of toClear) delete state.env[key]
        const prev = isRecord(state.messaging) && isRecord(state.messaging[platform.id]) ? state.messaging[platform.id] : null
        state.messaging = isRecord(state.messaging) ? state.messaging : {}
        state.messaging[platform.id] = {
          enabled: body.enabled !== undefined ? body.enabled : prev?.enabled === true,
          updated_at: new Date().toISOString()
        }
        saveState()
        return { ok: true, platform: platform.id }
      }
      return { ok: false, error: `${method} ${pathname} 不支持` }
    }

    if (route === '/api/cron/jobs' && method === 'GET') return state.cronJobs
    if (route === '/api/cron/jobs' && method === 'POST') {
      if (!isRecord(body)) return { ok: false, error: '请求体必须是对象' }
      const job = cronJobFrom(body)
      if (!job.prompt?.trim() || !job.schedule.expr.trim()) return { ok: false, error: 'prompt/schedule 不能为空' }
      if (body.id && state.cronJobs.some(j => j.id === job.id)) return { ok: false, error: '定时任务 id 已存在' }
      state.cronJobs.push(job)
      saveState()
      return job
    }
    if (seg[0] === 'api' && seg[1] === 'cron' && seg[2] === 'jobs' && seg[3]) {
      const job = state.cronJobs.find(j => j.id === seg[3])
      if (method === 'GET') return job || { ok: false, error: '定时任务不存在' }
      if (method === 'DELETE') {
        if (!job) return { ok: false, error: '定时任务不存在' }
        state.cronJobs = state.cronJobs.filter(j => j.id !== seg[3])
        saveState()
        return { ok: true }
      }
      if (job) {
        if (seg[4] === 'pause') {
          job.enabled = false
          job.state = 'paused'
        } else if (seg[4] === 'resume') {
          job.enabled = true
          job.state = 'scheduled'
        } else if (seg[4] === 'trigger') {
          return { ok: false, error: `${UNSUPPORTED}（定时任务不会真正执行）` }
        } else if (method === 'PUT' && !seg[4]) {
          const updates = isRecord(body?.updates) ? body.updates : null
          if (!updates || !Object.keys(updates).length) return { ok: false, error: 'updates 不能为空' }
          for (const k of ['name','prompt','schedule']) if (updates[k] !== undefined && typeof updates[k] !== 'string') return { ok: false, error: `${k} 必须是字符串` }
          if (updates.enabled !== undefined && typeof updates.enabled !== 'boolean') return { ok: false, error: 'enabled 必须是布尔' }
          if (!Object.keys(updates).some(k => ['name','prompt','schedule','enabled'].includes(k))) return { ok: false, error: '无可更新字段' }
          if (typeof updates.prompt === 'string' && !updates.prompt.trim()) return { ok: false, error: 'prompt 不能为空' }
          if (typeof updates.schedule === 'string' && !updates.schedule.trim()) return { ok: false, error: 'schedule 不能为空' }
          Object.assign(job, cronFields(updates))
        } else {
          return { ok: false, error: '不支持的操作' }
        }
        saveState()
        return job
      }
      return { ok: false, error: '定时任务不存在' }
    }

    if (route === '/api/profiles' && method === 'GET') {
      return { profiles: state.profiles.map(p => profileInfo(p)) }
    }
    if (route === '/api/profiles' && method === 'POST') {
      const name = typeof body?.name === 'string' ? body.name.trim() : ''
      if (!name) return { ok: false, error: '档案名不能为空' }
      if (!/^[A-Za-z0-9._-]+$/.test(name) || name.includes('..')) return { ok: false, error: '档案名不合法' }
      if (state.profiles.some(p => p.name === name)) return { ok: false, name, error: '档案已存在' }
      if (true) {
        state.profiles.push({
          name,
          is_default: false,
          model: state.model || null,
          provider: PROVIDER_SLUG,
          skill_count: 0,
          has_env: false,
          soul: body?.clone_from_default === true ? (state.profiles.find(p => p.is_default)?.soul || '') : ''
        })
        saveState()
      }
      return { ok: true, name, path: path.join(dataDir, 'profiles', name) }
    }
    if (seg[0] === 'api' && seg[1] === 'profiles' && seg[2]) {
      const profile = state.profiles.find(p => p.name === seg[2])
      if (seg[3] === 'soul' && method === 'GET') {
        if (!profile) return { ok: false, content: '', exists: false, error: '档案不存在' }
        return { content: profile.soul || '', exists: Boolean(profile.soul) }
      }
      if (seg[3] === 'soul' && method === 'PUT') {
        if (!profile) return { ok: false, error: '档案不存在' }
        if (typeof body?.content !== 'string') return { ok: false, error: 'content 必须是字符串' }
        profile.soul = body.content
        saveState()
        return { ok: true }
      }
      if (seg[3] === 'setup-command') return { command: `# ${UNSUPPORTED}` }
      if (method === 'PATCH') {
        const newName = typeof body?.new_name === 'string' ? body.new_name.trim() : ''
        if (newName && (!/^[A-Za-z0-9._-]+$/.test(newName) || newName.includes('..'))) return { ok: false, error: '档案名不合法' }
        const canRename = profile && !profile.is_default && newName && !state.profiles.some(p => p !== profile && p.name === newName)
        if (canRename) { profile.name = newName; saveState() }
        return { ok: Boolean(canRename), name: profile?.name || seg[2], path: path.join(dataDir, 'profiles', profile?.name || seg[2]), ...(canRename ? {} : { error: '无法重命名（默认档案/重名/空名）' }) }
      }
      if (method === 'DELETE') {
        if (!profile || profile.is_default) return { ok: false, error: '档案不存在或为默认档案', path: path.join(dataDir, 'profiles', seg[2]) }
        state.profiles = state.profiles.filter(p => p.name !== seg[2])
        saveState()
        return { ok: true, path: path.join(dataDir, 'profiles', seg[2]) }
      }
    }

    if (route === '/api/analytics/usage' && method === 'GET') {
      const days = Math.max(1, Number(query.get('days')) || 30)
      return analytics(days)
    }
    if (route === '/api/logs' && method === 'GET') {
      const lines = Math.max(1, Number(query.get('lines')) || 200)
      return { file: String(query.get('file') || 'gui'), lines: logLines.slice(-lines) }
    }
    if (route === '/api/gateway/restart' && method === 'POST') {
      return { name: 'gateway', ok: false, pid: null, error: UNSUPPORTED }
    }
    if (route === '/api/hermes/update' && method === 'POST') {
      return { name: 'update', ok: false, pid: null, error: UNSUPPORTED }
    }
    if (seg[0] === 'api' && seg[1] === 'actions' && seg[3] === 'status') {
      return { name: seg[2], ok: false, running: false, pid: null, exit_code: 1, lines: [UNSUPPORTED], error: UNSUPPORTED }
    }
    if (route === '/api/audio/transcribe' && method === 'POST') {
      return { ok: false, transcript: '', error: UNSUPPORTED }
    }
    if (route === '/api/audio/speak' && method === 'POST') {
      return { ok: false, data_url: '', mime_type: 'audio/mpeg', error: UNSUPPORTED }
    }
    if (route === '/api/audio/elevenlabs/voices' && method === 'GET') {
      return { available: false, voices: [] }
    }

    const err = new Error(`适配层没有这个接口：${method} ${pathname}`)
    err.statusCode = 404
    throw err
  }

  function cronFields(input) {
    const clean = sanitizeCron({ ...input, id: 'x' })
    const out = {}
    for (const k of ['name','prompt','deliver','enabled']) if (input[k] !== undefined) out[k] = clean[k]
    if (input.schedule !== undefined) { out.schedule = clean.schedule; out.schedule_display = clean.schedule_display }
    if (input.enabled !== undefined) out.state = clean.enabled ? 'scheduled' : 'paused'
    return out
  }

  function cronJobFrom(input) { return sanitizeCron(isRecord(input) ? input : {}) }

  function profileInfo(p) {
    return {
      name: p.name,
      path: path.join(dataDir, 'profiles', p.name),
      is_default: Boolean(p.is_default),
      model: (p.model && !isBanned(p.model) ? p.model : null) || (state.model && !isBanned(state.model) ? state.model : null),
      provider: typeof p.provider === 'string' && p.provider ? p.provider : PROVIDER_SLUG,
      skill_count: num(p.skill_count),
      has_env: Boolean(p.has_env)
    }
  }

  function analytics(days) {
    const since = Date.now() - days * 86400000
    const dailyMap = new Map()
    const modelMap = new Map()
    let totalInput = 0
    let totalOutput = 0
    let totalCalls = 0
    let totalCached = 0
    let totalReasoning = 0
    let totalSessions = 0
    for (const s of state.sessions) {
      if (s.last_active * 1000 < since) continue
      totalSessions += 1
      const input = s.usage?.input || 0
      const output = s.usage?.output || 0
      const calls = s.usage?.calls || 0
      totalInput += input
      totalOutput += output
      totalCalls += calls
      totalCached += s.usage?.cached || 0
      totalReasoning += s.usage?.reasoning || 0
      const day = new Date(Math.min(ts(s.last_active), 4102444799) * 1000).toISOString().slice(0, 10)
      const d = dailyMap.get(day) || {
        day,
        input_tokens: 0,
        output_tokens: 0,
        cache_read_tokens: 0,
        reasoning_tokens: 0,
        estimated_cost: 0,
        actual_cost: 0,
        sessions: 0,
        api_calls: 0
      }
      d.input_tokens += input
      d.output_tokens += output
      d.sessions += 1
      d.api_calls += calls
      d.cache_read_tokens += s.usage?.cached || 0
      d.reasoning_tokens += s.usage?.reasoning || 0
      dailyMap.set(day, d)
      const perModel = isRecord(s.usage_by_model) && Object.keys(s.usage_by_model).length
        ? Object.entries(s.usage_by_model).filter(([k]) => !isBanned(k)).map(([k, v]) => [k, { ...v }])
        : [[s.last_model || s.model || state.model || 'unknown', { input, output, cached: s.usage?.cached || 0, reasoning: s.usage?.reasoning || 0, calls }]]
      { const sum = k => perModel.reduce((a, [, v]) => a + num(v?.[k]), 0)
        const residual = { input: input - sum('input'), output: output - sum('output'), cached: (s.usage?.cached || 0) - sum('cached'), reasoning: (s.usage?.reasoning || 0) - sum('reasoning'), calls: calls - sum('calls') }
        if (Object.values(residual).some(v => v > 0)) perModel.push(['unknown', { input: Math.max(0, residual.input), output: Math.max(0, residual.output), cached: Math.max(0, residual.cached), reasoning: Math.max(0, residual.reasoning), calls: Math.max(0, residual.calls) }]) }
      for (const field of ['input','output','cached','reasoning','calls']) {
        const cap = field === 'input' ? input : field === 'output' ? output : field === 'cached' ? (s.usage?.cached || 0) : field === 'reasoning' ? (s.usage?.reasoning || 0) : calls
        let excess = perModel.reduce((a, [, v]) => a + num(v?.[field]), 0) - cap
        for (let i = perModel.length - 1; i >= 0 && excess > 0; i -= 1) {
          const v = perModel[i][1]; if (!isRecord(v)) continue
          const cut = Math.min(excess, num(v[field])); v[field] = num(v[field]) - cut; excess -= cut
        }
      }
      for (const [model, pu] of perModel) {
        if (!num(pu?.input) && !num(pu?.output) && !num(pu?.cached) && !num(pu?.reasoning) && !num(pu?.calls)) continue
        const m = modelMap.get(model) || { model, input_tokens: 0, output_tokens: 0, cache_read_tokens: 0, reasoning_tokens: 0, estimated_cost: 0, sessions: 0, api_calls: 0 }
        m.input_tokens += num(pu?.input); m.output_tokens += num(pu?.output)
        m.cache_read_tokens += Math.min(num(pu?.cached), num(pu?.input)); m.reasoning_tokens += num(pu?.reasoning)
        if (!m._seen?.has(s.id)) { m.sessions += 1; (m._seen = m._seen || new Set()).add(s.id) } m.api_calls += num(pu?.calls)
        modelMap.set(model, m)
      }
    }
    return {
      period_days: days,
      daily: [...dailyMap.values()].sort((a, b) => a.day.localeCompare(b.day)),
      by_model: [...modelMap.values()].map(({ _seen, ...rest }) => rest),
      totals: {
        total_input: totalInput,
        total_output: totalOutput,
        total_cache_read: totalCached,
        total_reasoning: totalReasoning,
        total_estimated_cost: 0,
        total_actual_cost: 0,
        total_sessions: totalSessions,
        total_api_calls: totalCalls
      },
      skills: {
        summary: { total_skill_loads: 0, total_skill_edits: 0, total_skill_actions: 0, distinct_skills_used: 0 },
        top_skills: []
      }
    }
  }

  // ----- HTTP/WS 服务 -----
  function authorized(req, url) {
    const header = req.headers['x-hermes-session-token']
    if (header && header === localToken) return true
    if (url.searchParams.get('token') === localToken) return true
    return false
  }

  async function onHttpRequest(req, res) {
    const url = new URL(req.url || '/', 'http://127.0.0.1')
    const send = (status, value) => {
      const payload = Buffer.from(JSON.stringify(value))
      res.writeHead(status, { 'Content-Type': 'application/json', 'Content-Length': payload.length })
      res.end(payload)
    }
    try {
      if (!url.pathname.startsWith('/api/')) {
        send(404, { ok: false, error: '接口不存在' })
        return
      }
      if (!authorized(req, url)) {
        send(401, { ok: false, error: '未授权' })
        return
      }
      const chunks = []
      let size = 0
      for await (const c of req) {
        size += c.length
        if (size > 32 * 1024 * 1024) throw new Error('请求体过大')
        chunks.push(c)
      }
      let body
      const text = Buffer.concat(chunks).toString('utf8')
      if (text) {
        try {
          body = JSON.parse(text)
        } catch {
          // 坏 JSON 直接 400，绝不当空 body 继续（否则会误建会话等副作用）。
          send(400, { ok: false, error: '请求体不是合法 JSON' })
          return
        }
        if (!isRecord(body)) {
          send(400, { ok: false, error: '请求体必须是 JSON 对象' })
          return
        }
      }
      const result = await handleApi(req.method || 'GET', url.pathname, url.searchParams, body)
      if (isRecord(result) && result.ok === false) {
        send(String(result.error || '').includes(UNSUPPORTED) ? 501 : 400, result)
      } else {
        send(200, result === undefined ? { ok: true } : result)
      }
    } catch (err) {
      send(err.statusCode || 500, { error: err instanceof Error ? err.message : String(err) })
    }
  }

  function onUpgrade(req, socket) {
    const url = new URL(req.url || '/', 'http://127.0.0.1')
    const key = req.headers['sec-websocket-key']
    if (url.pathname !== '/api/ws' || !key || !authorized(req, url)) {
      socket.write('HTTP/1.1 401 Unauthorized\r\nConnection: close\r\n\r\n')
      socket.destroy()
      return
    }
    socket.write(
      'HTTP/1.1 101 Switching Protocols\r\n' +
        'Upgrade: websocket\r\n' +
        'Connection: Upgrade\r\n' +
        `Sec-WebSocket-Accept: ${wsAcceptKey(key)}\r\n\r\n`
    )
    const client = new WsClient(
      socket,
      async (c, text) => {
        let frame
        try {
          frame = JSON.parse(text)
        } catch {
          return
        }
        if (frame.id === undefined || frame.id === null || !frame.method) return
        try {
          const result = await handleRpc(frame.method, isRecord(frame.params) ? frame.params : {})
          c.sendJson({ jsonrpc: '2.0', id: frame.id, result: result === undefined ? { ok: true } : result })
        } catch (err) {
          c.sendJson({
            jsonrpc: '2.0',
            id: frame.id,
            error: { code: -32000, message: err instanceof Error ? err.message : String(err) }
          })
        }
      },
      c => wsClients.delete(c)
    )
    wsClients.add(client)
    client.sendJson({
      jsonrpc: '2.0',
      method: 'event',
      params: { type: 'gateway.ready', payload: {} }
    })
    // 让渲染层立刻知道当前模型（session.info 全局广播）。
    void currentModel().then(model => {
      if (model) {
        client.sendJson({
          jsonrpc: '2.0',
          method: 'event',
          params: { type: 'session.info', payload: { model, provider: PROVIDER_SLUG, running: false } }
        })
      }
    })
  }

  async function start() {
    if (server) return connectionInfo()
    fs.mkdirSync(dataDir, { recursive: true })
    server = http.createServer((req, res) => void onHttpRequest(req, res))
    server.on('upgrade', onUpgrade)
    await new Promise((resolve, reject) => {
      server.once('error', reject)
      server.listen(0, '127.0.0.1', resolve)
    })
    port = server.address().port
    remember(`[reformed] 适配层已启动 http://127.0.0.1:${port}（网关：${redactUrl(gateway().url) || '未配置'}）`)
    return connectionInfo()
  }

  function connectionInfo() {
    return {
      baseUrl: `http://127.0.0.1:${port}`,
      wsUrl: `ws://127.0.0.1:${port}/api/ws?token=${encodeURIComponent(localToken)}`,
      token: localToken,
      port
    }
  }

  async function stop() {
    flushState()
    for (const controller of inflight.values()) controller.abort()
    for (const client of [...wsClients]) client.close()
    if (server) {
      await new Promise(resolve => server.close(resolve))
      server = null
    }
  }

  // 旧版明文 env 读入后立即加密重写，不等下一次保存。
  if (envNeedsMigration) {
    try { flushState() } catch (err) { log(`[reformed] env 密钥加密迁移失败：${err.message}`) }
  }

  return {
    // 消费方：主进程新建终端时注入环境变量（只给合法变量名）。
    getEnvForTerminal() {
      return Object.fromEntries(Object.entries(state.env).filter(([k, v]) => /^[A-Za-z_][A-Za-z0-9_]*$/.test(k) && typeof v === 'string' && v))
    },
    start,
    stop,
    connectionInfo,
    handleApi,
    handleRpc,
    probeGateway,
    fetchModels,
    importSessions,
    importLegacyData,
    flushState,
    gateway,
    _state: state,
    _ws: { wsAcceptKey, wsEncodeFrame, wsDecodeFrames }
  }
}

module.exports = {
  createReformedAdapter,
  gatewayV1Base,
  redactUrl,
  NO_GATEWAY,
  PROVIDER_SLUG,
  AUX_TASKS,
  MODEL_CHAIN,
  personalityPrompt,
  approvalPolicyPrompt,
  catastrophicCommandMatch,
  redactSecretsText
}

import {
  Brain,
  Globe,
  type IconComponent,
  Lock,
  MessageCircle,
  Mic,
  Monitor,
  Moon,
  Palette,
  Sparkles,
  Sun,
  Wrench
} from '@/lib/icons'
import type { ThemeMode } from '@/themes/context'

import type { DesktopConfigSection, SettingsView } from './types'

interface ProviderPrefix {
  prefix: string
  name: string
  priority: number
}

export const EMPTY_SELECT_VALUE = '__hermes_empty__'
export const CONTROL_TEXT = 'text-[0.8125rem]'

export const PROVIDER_GROUPS: ProviderPrefix[] = [
  { prefix: 'NOUS_', name: 'Nous Portal', priority: 0 },
  { prefix: 'ANTHROPIC_', name: 'Anthropic', priority: 1 },
  { prefix: 'DASHSCOPE_', name: 'DashScope (Qwen)', priority: 2 },
  { prefix: 'HERMES_QWEN_', name: 'DashScope (Qwen)', priority: 2 },
  { prefix: 'DEEPSEEK_', name: 'DeepSeek', priority: 3 },
  { prefix: 'GOOGLE_', name: 'Gemini', priority: 4 },
  { prefix: 'GEMINI_', name: 'Gemini', priority: 4 },
  { prefix: 'GLM_', name: 'GLM / Z.AI', priority: 5 },
  { prefix: 'ZAI_', name: 'GLM / Z.AI', priority: 5 },
  { prefix: 'Z_AI_', name: 'GLM / Z.AI', priority: 5 },
  { prefix: 'HF_', name: 'Hugging Face', priority: 6 },
  { prefix: 'KIMI_', name: 'Kimi / Moonshot', priority: 7 },
  { prefix: 'MINIMAX_', name: 'MiniMax', priority: 8 },
  { prefix: 'MINIMAX_CN_', name: 'MiniMax (China)', priority: 9 },
  { prefix: 'OPENCODE_GO_', name: 'OpenCode Go', priority: 10 },
  { prefix: 'OPENCODE_ZEN_', name: 'OpenCode Zen', priority: 11 },
  { prefix: 'OPENROUTER_', name: 'OpenRouter', priority: 12 },
  { prefix: 'XIAOMI_', name: 'Xiaomi MiMo', priority: 13 }
]

export const BUILTIN_PERSONALITIES = [
  'helpful',
  'concise',
  'technical',
  'creative',
  'teacher',
  'kawaii',
  'catgirl',
  'pirate',
  'shakespeare',
  'surfer',
  'noir',
  'uwu',
  'philosopher',
  'hype'
]

// Schema-side select overrides for desktop-relevant enum fields whose
// backend schema only declares a string type.
export const ENUM_OPTIONS: Record<string, string[]> = {
  'agent.image_input_mode': ['auto', 'native', 'text'],
  'approvals.mode': ['manual', 'smart', 'yolo'],
  'code_execution.mode': ['project', 'strict'],
  'context.engine': ['compressor', 'default', 'custom'],
  'agent.reasoning_effort': ['', 'none', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max', 'ultra-max'],
  'delegation.reasoning_effort': ['', 'none', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max', 'ultra-max'],
  'memory.provider': ['', 'builtin', 'honcho'],
  'stt.elevenlabs.model_id': ['scribe_v2', 'scribe_v1'],
  'stt.local.model': ['tiny', 'base', 'small', 'medium', 'large-v3'],
  'tts.openai.voice': ['alloy', 'echo', 'fable', 'onyx', 'nova', 'shimmer']
}

// 下拉选项值 -> 中文显示（值本身仍是英文枚举，存配置不变）。
export const OPTION_LABELS: Record<string, Record<string, string>> = {
  'display.personality': {
    none: '无（默认）',
    helpful: '乐于助人',
    concise: '简洁',
    technical: '技术型',
    creative: '有创意',
    teacher: '老师',
    kawaii: '可爱',
    catgirl: '猫娘',
    pirate: '海盗',
    shakespeare: '莎士比亚',
    surfer: '冲浪手',
    noir: '黑色电影',
    uwu: '软萌',
    philosopher: '哲学家',
    hype: '热血'
  },
  'agent.image_input_mode': {
    auto: '自动（原图被拒改文本）',
    native: '原图发送',
    text: '只发文件名'
  },
  'agent.reasoning_effort': {
    '': '默认（不发送）',
    none: '关闭思考',
    minimal: '最小',
    low: '低',
    medium: '中',
    high: '高',
    xhigh: '极高',
    max: '最高',
    'ultra-max': '超高（此路由实际发送 最高）'
  },
  'approvals.mode': {
    manual: '手动（全部先询问）',
    smart: '智能（安全自动，风险询问）',
    yolo: 'YOLO（自动批准，灾难性命令仍拒绝）'
  }
}

export const FIELD_LABELS: Record<string, string> = {
  model: '默认模型',
  model_context_length: '上下文窗口',
  fallback_providers: '备用模型',
  toolsets: '启用的工具集',
  timezone: '时区',
  'display.personality': '个性',
  'display.skin': '皮肤名称',
  'display.show_reasoning': '推理内容块',
  'agent.max_turns': '智能体最大步数',
  'agent.image_input_mode': '图片附件',
  'terminal.cwd': '工作目录',
  file_read_max_chars: '文件读取上限',
  'tool_output.max_bytes': '终端输出上限',
  'tool_output.max_lines': '文件分页上限',
  'tool_output.max_line_length': '行长上限',
  'code_execution.mode': '代码执行模式',
  'approvals.mode': '审批模式',
  'approvals.timeout': '审批超时',
  'approvals.mcp_reload_confirm': '确认 MCP 重载',
  command_allowlist: '命令白名单',
  'security.redact_secrets': '隐藏密钥',
  'security.allow_private_urls': '允许私有 URL',
  'browser.allow_private_urls': '浏览器私有 URL',
  'browser.auto_local_for_private_urls': '私有 URL 使用本地浏览器',
  'browser.headless': '无头浏览器',
  'browser.user_agent': 'User-Agent',
  'checkpoints.enabled': '文件检查点',
  'checkpoints.max_snapshots': '检查点上限',
  'voice.record_key': '语音快捷键',
  'voice.max_recording_seconds': '最长录音时长',
  'stt.enabled': '语音转文字',
  'stt.local.model': '本地转写模型',
  'stt.local.language': '转写语言',
  'stt.elevenlabs.model_id': 'ElevenLabs 转写模型',
  'stt.elevenlabs.language_code': 'ElevenLabs 语言',
  'stt.elevenlabs.tag_audio_events': '标记音频事件',
  'stt.elevenlabs.diarize': '说话人分离',
  'tts.provider': '文字转语音服务商',
  'tts.edge.voice': 'Edge 语音',
  'tts.openai.model': 'OpenAI 语音模型',
  'tts.openai.voice': 'OpenAI 语音',
  'tts.elevenlabs.voice_id': 'ElevenLabs 语音',
  'tts.elevenlabs.model_id': 'ElevenLabs 模型',
  'memory.memory_enabled': '持久记忆',
  'memory.user_profile_enabled': '用户画像',
  'memory.memory_char_limit': '记忆容量',
  'memory.user_char_limit': '画像容量',
  'memory.provider': '记忆服务商',
  'context.engine': '上下文引擎',
  'compression.enabled': '自动压缩',
  'compression.threshold': '压缩阈值',
  'compression.target_ratio': '压缩目标',
  'compression.protect_last_n': '受保护的最近消息',
  'agent.api_max_retries': 'API 重试次数',
  'agent.service_tier': '服务等级',
  'agent.reasoning_effort': '推理强度',
  'agent.tool_use_enforcement': '强制使用工具',
  'delegation.model': '子智能体模型',
  'delegation.provider': '子智能体服务商',
  'delegation.max_iterations': '子智能体轮次上限',
  'delegation.max_concurrent_children': '并行子智能体',
  'delegation.child_timeout_seconds': '子智能体超时',
  'delegation.reasoning_effort': '子智能体推理强度',
  'notifications.enabled': '桌面通知',
  'notifications.task_complete': '回复完成通知',
  'notifications.error': '出错通知',
  'notifications.sound': '通知提示音'
}

export const FIELD_DESCRIPTIONS: Record<string, string> = {
  model: '新对话默认使用，除非在输入框处另选模型。',
  model_context_length: '上下文上限（tokens）：超限时发送前丢弃最早的历史消息；填 0 表示不限。',
  fallback_providers: '默认模型失败时依次尝试的备用「服务商:模型」。',
  'display.personality': '默认助手风格，注入每轮系统提示；选「无」则不注入。',
  'display.skin': '桌面皮肤/主题名称（仅保存；明暗与主题标在外观页即时切换）。',
  timezone: 'IANA 时区名（如 Asia/Shanghai）：消息时间按此时区显示，当前时间注入系统提示；留空用系统时区。',
  'display.show_reasoning': '显示推理内容块；关掉后不推送也不保存推理内容。',
  'agent.image_input_mode': '原图发送 / 只发文件名 / 自动（原图被拒时改文本重试）。',
  'terminal.cwd': '工具与终端工作的默认项目文件夹。',
  'code_execution.mode': '代码执行限定在当前项目的严格程度。',
  'browser.headless': '无头浏览器模式（写入系统提示的浏览器策略；网关模式不启动浏览器）。',
  'browser.user_agent': '浏览器 User-Agent（写入系统提示的浏览器策略；留空用默认）。',
  file_read_max_chars: 'Hermes 单次文件请求可读取的最大字符数。',
  'approvals.mode': 'Hermes 如何处理需要明确审批的命令。',
  'approvals.timeout': '审批提示等待多久后超时。',
  'security.redact_secrets': '尽可能在模型可见内容中隐藏检测到的密钥。',
  'checkpoints.enabled': '编辑文件前创建可回滚快照。',
  'memory.memory_enabled': '把最近其他会话的主题注入系统提示，做跨会话回忆。',
  'memory.user_profile_enabled': '把默认配置档案的 SOUL 注入系统提示。',
  'context.engine': '长对话接近上下文上限时的管理策略。',
  'compression.enabled': '对话变长时总结较早的上下文。',
  'stt.enabled': '启用本地或服务商提供的语音转写。',
  'stt.elevenlabs.language_code': '可选的 ISO-639-3 语言代码；留空由 ElevenLabs 自动检测。',
  'agent.max_turns': '单轮步数上限，随请求 max_turns 发给网关。',
  'agent.service_tier': '随请求 service_tier 发给网关；留空不发。',
  'agent.reasoning_effort': '随请求 reasoning_effort 发给网关；留空不发，用网关默认。'
}

// Curated desktop config surface: only fields a user might tune from the app.
export const SECTIONS: DesktopConfigSection[] = [
  {
    id: 'model',
    label: '模型',
    icon: Sparkles,
    keys: ['model', 'model_context_length', 'fallback_providers']
  },
  {
    id: 'chat',
    label: '聊天',
    icon: MessageCircle,
    keys: ['display.personality', 'timezone', 'display.show_reasoning', 'agent.image_input_mode']
  },
  {
    id: 'appearance',
    label: '外观',
    icon: Palette,
    keys: ['display.skin']
  },
  {
    id: 'workspace',
    label: '工作区',
    icon: Monitor,
    keys: ['terminal.cwd', 'code_execution.mode', 'file_read_max_chars']
  },
  {
    id: 'safety',
    label: '安全',
    icon: Lock,
    keys: [
      'approvals.mode',
      'approvals.timeout',
      'approvals.mcp_reload_confirm',
      'command_allowlist',
      'security.redact_secrets',
      'security.allow_private_urls',
      'checkpoints.enabled'
    ]
  },
  {
    id: 'browser',
    label: 'Browser',
    icon: Globe,
    keys: [
      'browser.allow_private_urls',
      'browser.auto_local_for_private_urls',
      'browser.headless',
      'browser.user_agent'
    ]
  },
  {
    id: 'memory',
    label: '记忆与上下文',
    icon: Brain,
    keys: [
      'memory.memory_enabled',
      'memory.user_profile_enabled',
      'memory.memory_char_limit',
      'memory.user_char_limit',
      'memory.provider',
      'context.engine',
      'compression.enabled',
      'compression.threshold',
      'compression.target_ratio',
      'compression.protect_last_n'
    ]
  },
  {
    id: 'voice',
    label: '语音',
    icon: Mic,
    keys: [
      'tts.provider',
      'stt.enabled',
      'tts.edge.voice',
      'tts.openai.model',
      'tts.openai.voice',
      'tts.elevenlabs.voice_id',
      'tts.elevenlabs.model_id',
      'stt.local.model',
      'stt.local.language',
      'stt.elevenlabs.model_id',
      'stt.elevenlabs.language_code',
      'stt.elevenlabs.tag_audio_events',
      'stt.elevenlabs.diarize',
      'voice.record_key',
      'voice.max_recording_seconds'
    ]
  },
  {
    id: 'advanced',
    label: '高级',
    icon: Wrench,
    keys: [
      'toolsets',
      'tool_output.max_bytes',
      'tool_output.max_lines',
      'tool_output.max_line_length',
      'checkpoints.max_snapshots',
      'agent.max_turns',
      'agent.reasoning_effort',
      'agent.api_max_retries',
      'agent.service_tier',
      'agent.tool_use_enforcement',
      'delegation.model',
      'delegation.provider',
      'delegation.max_iterations',
      'delegation.max_concurrent_children',
      'delegation.child_timeout_seconds',
      'delegation.reasoning_effort'
    ]
  }
]

export interface ModeOption {
  id: ThemeMode
  label: string
  description: string
  icon: IconComponent
}

export const MODE_OPTIONS: ModeOption[] = [
  { id: 'light', label: '浅色', description: '明亮的桌面界面', icon: Sun },
  { id: 'dark', label: '深色', description: '低眩光工作区', icon: Moon },
  { id: 'system', label: '跟随系统', description: '跟随操作系统外观', icon: Monitor }
]

export const SEARCH_PLACEHOLDER: Record<SettingsView, string> = {
  'config:model': '搜索模型设置…',
  'config:chat': '搜索对话设置…',
  'config:appearance': '搜索外观设置…',
  'config:workspace': '搜索工作区设置…',
  'config:safety': '搜索安全与审批…',
  'config:browser': '搜索浏览器设置…',
  passwords: '搜索密码与登录…',
  'config:memory': '搜索记忆与上下文…',
  'config:voice': '搜索语音设置…',
  'config:advanced': '搜索高级设置…',
  notifications: '搜索通知与显示设置…',
  billing: '搜索模型用量…',
  providers: '搜索模型…',
  gateway: '搜索网关设置…',
  'web-access': '搜索网页访问设置…',
  shortcuts: '搜索快捷键…',
  'tools-keys': '搜索工具、密钥与 MCP…',
  sessions: '搜索会话…',
  backup: '搜索备份与迁移…',
  plugins: '搜索插件技能…',
  'about-version': '搜索版本信息…',
  'about-uninstall': '搜索卸载说明…'
}

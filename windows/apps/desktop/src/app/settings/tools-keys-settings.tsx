import type { HermesGateway } from '@/hermes'

import { KeysSettings } from './keys-settings'
import { McpSettings } from './mcp-settings'
import { SettingsContent } from './primitives'
import { ToolsSettings } from './tools-settings'
import type { SearchProps } from './types'

/** 工具与密钥：工具集 + API 密钥 + MCP 服务器（安全/语音分到各自设置页）。 */
export function ToolsKeysSettings({
  query,
  gateway,
  onConfigSaved
}: SearchProps & {
  gateway?: HermesGateway | null
  onConfigSaved?: () => void
}) {
  return (
    <SettingsContent>
      <ToolsSettings embedded query={query} showSkills={false} />

      <div className="mt-8">
        <KeysSettings embedded query={query} />
      </div>

      <div className="mt-8">
        <McpSettings embedded gateway={gateway} onConfigSaved={onConfigSaved} query={query} />
      </div>
    </SettingsContent>
  )
}

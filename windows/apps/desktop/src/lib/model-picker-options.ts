import type { ModelOptionsResponse } from '@/types/hermes'

export interface ComposerModelOption {
  model: string
  provider: string
  providerName: string
}

// Must match MODEL_CHAIN in electron/reformed-adapter.cjs. Used as the visible
// fallback list when /api/model/options has not loaded or the gateway fails.
export const MODEL_CHAIN = [
  'deepseek-v4.1-flash',
  'muse-ember-1.1',
  'muse-spark-1.2-contributor',
  'muse-spark-1.3-contributor'
] as const

const FALLBACK_PROVIDER = 'reformed'
const FALLBACK_PROVIDER_NAME = 'Reformed 网关'

export function composerModelOptions(
  data: ModelOptionsResponse | undefined,
  currentProvider: string,
  currentModel: string
): ComposerModelOption[] {
  const options: ComposerModelOption[] = []
  const seen = new Set<string>()
  const add = (provider: string, providerName: string, model: string) => {
    const cleanModel = String(model || '').trim()
    if (!cleanModel) return
    const cleanProvider = String(provider || FALLBACK_PROVIDER).trim() || FALLBACK_PROVIDER
    const key = `${cleanProvider}\u0000${cleanModel}`
    if (seen.has(key)) return
    seen.add(key)
    options.push({ provider: cleanProvider, providerName: providerName || cleanProvider, model: cleanModel })
  }

  const providers = [...(data?.providers ?? [])].sort((a, b) => {
    if (a.slug === currentProvider) return -1
    if (b.slug === currentProvider) return 1
    if (a.is_current) return -1
    if (b.is_current) return 1
    return 0
  })

  if (currentModel.trim()) {
    add(currentProvider || providers[0]?.slug || FALLBACK_PROVIDER, providers.find(p => p.slug === currentProvider)?.name || FALLBACK_PROVIDER_NAME, currentModel)
  }

  let gatewayModelCount = 0
  for (const provider of providers) {
    for (const model of provider.models ?? []) {
      if (String(model || '').trim()) gatewayModelCount += 1
      add(provider.slug, provider.name, model)
    }
  }

  if (gatewayModelCount === 0) {
    for (const model of MODEL_CHAIN) add(FALLBACK_PROVIDER, FALLBACK_PROVIDER_NAME, model)
  }

  return options
}

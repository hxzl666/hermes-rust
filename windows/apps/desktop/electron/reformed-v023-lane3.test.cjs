'use strict'
// v0.2.3 Lane 3: 设置 21 分区 schema 覆盖、模型选择器后端（收藏/自定义模型/MoA/刷新）、
// 思考开关与推理强度持久化+请求映射、备份导出/导入与迁移状态。
const assert = require('node:assert/strict')
const fs = require('node:fs')
const http = require('node:http')
const os = require('node:os')
const path = require('node:path')
const { test, before, after } = require('node:test')
const { createReformedAdapter, MODEL_CHAIN } = require('./reformed-adapter.cjs')

let mock, adapter, info, dataDir
const chatRequests = []
let mockMessages = [
  { id: 'deepseek-v4.1-flash' },
  { id: 'muse-ember-1.1' },
  { id: 'muse-spark-1.2-contributor' },
  { id: 'muse-spark-1.3-contributor' }
]
let moaReplies = {
  'deepseek-v4.1-flash': '短的',
  'muse-ember-1.1': '这是 MoA 里最长的非空回复，应当被选中。',
  'muse-spark-1.2-contributor': '中等长度的回复'
}

function sse(res, obj) {
  res.write(`data: ${JSON.stringify(obj)}\n\n`)
}

before(async () => {
  mock = http.createServer((req, res) => {
    const url = new URL(req.url, 'http://127.0.0.1')
    if (url.pathname === '/v1/models') {
      res.writeHead(200, { 'Content-Type': 'application/json' })
      res.end(JSON.stringify({ data: mockMessages }))
      return
    }
    if (url.pathname === '/v1/chat/completions' && req.method === 'POST') {
      const chunks = []
      req.on('data', c => chunks.push(c))
      req.on('end', () => {
        const body = JSON.parse(Buffer.concat(chunks).toString('utf8'))
        chatRequests.push(body)
        if (body.stream === false && body.model !== undefined && Object.prototype.hasOwnProperty.call(moaReplies, body.model)) {
          res.writeHead(200, { 'Content-Type': 'application/json' })
          res.end(JSON.stringify({
            choices: [{ message: { content: moaReplies[body.model] } }],
            usage: { prompt_tokens: 5, completion_tokens: 3 }
          }))
          return
        }
        res.writeHead(200, { 'Content-Type': 'text/event-stream' })
        sse(res, { choices: [{ delta: { content: '好的，已处理。' } }] })
        sse(res, { choices: [{ delta: {}, finish_reason: 'stop' }], usage: { prompt_tokens: 3, completion_tokens: 2 } })
        res.end('data: [DONE]\n\n')
      })
      return
    }
    res.writeHead(404)
    res.end('{}')
  })
  await new Promise(r => mock.listen(0, '127.0.0.1', r))
  dataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'reformed-v023-lane3-'))
  adapter = createReformedAdapter({
    dataDir: path.join(dataDir, 'reformed-adapter'),
    version: '0.2.3-test',
    getGatewayConfig: () => ({ url: `http://127.0.0.1:${mock.address().port}`, token: 't' })
  })
  info = await adapter.start()
})

after(async () => {
  await adapter.stop()
  await new Promise(r => mock.close(r))
  fs.rmSync(dataDir, { recursive: true, force: true })
})

const H = () => ({ 'X-Hermes-Session-Token': info.token, 'Content-Type': 'application/json' })
async function api(pathname, options = {}) {
  const res = await fetch(`${info.baseUrl}${pathname}`, {
    method: options.method || 'GET',
    headers: H(),
    body: options.body === undefined ? undefined : JSON.stringify(options.body)
  })
  return { status: res.status, json: await res.json().catch(() => null) }
}
async function putConfig(config) {
  const r = await api('/api/config', { method: 'PUT', body: { config } })
  assert.equal(r.status, 200, JSON.stringify(r.json))
}
async function chat(text, preferredSessionId) {
  const created = preferredSessionId ? { session_id: preferredSessionId } : await adapter.handleRpc('session.create', {})
  const beforeMsgs = adapter._state.sessions.find(s => s.id === created.session_id).messages.length
  await adapter.handleRpc('prompt.submit', { session_id: created.session_id, text })
  const t0 = Date.now()
  for (;;) {
    const s = adapter._state.sessions.find(x => x.id === created.session_id)
    if (s.messages.length > beforeMsgs + 1) return created.session_id
    if (Date.now() - t0 > 8000) throw new Error('chat timeout')
    await new Promise(r => setTimeout(r, 25))
  }
}

test('settings SECTIONS keys all exist in adapter schema/defaults (21-section audit)', async () => {
  const source = fs.readFileSync(path.resolve(__dirname, '../src/app/settings/constants.ts'), 'utf8')
  const start = source.indexOf('export const SECTIONS')
  const end = source.indexOf('export interface ModeOption', start)
  assert.ok(start > 0 && end > start, 'SECTIONS block not found')
  const block = source.slice(start, end)
  const keyArrays = [...block.matchAll(/keys:\s*\[([^\]]*)\]/g)].map(m => m[1])
  const keys = [...new Set(keyArrays.flatMap(body => [...body.matchAll(/'([a-z0-9_.]+)'/g)].map(m => m[1])))]
  assert.ok(keys.length >= 50, `expected >= 50 SECTIONS keys, got ${keys.length}`)
  const schema = (await api('/api/config/schema')).json.fields
  const defaults = (await api('/api/config/defaults')).json
  const config = (await api('/api/config')).json
  const getNested = (obj, key) => key.split('.').reduce((cur, part) => (cur && typeof cur === 'object' ? cur[part] : undefined), obj)
  for (const key of keys) {
    assert.ok(schema[key], `CONFIG_SCHEMA 缺 key: ${key}`)
    assert.ok(typeof schema[key].description === 'string' && schema[key].description.length > 0, `schema 缺中文描述: ${key}`)
    assert.notEqual(getNested(defaults, key), undefined, `DEFAULT_CONFIG 缺 key: ${key}`)
    assert.notEqual(getNested(config, key), undefined, `当前 config 缺 key: ${key}`)
  }
  for (const key of ['display.skin', 'browser.allow_private_urls', 'browser.auto_local_for_private_urls', 'browser.headless', 'browser.user_agent']) {
    assert.ok(schema[key], `新增设置字段缺失: ${key}`)
  }
})

test('custom models: add/edit/delete persist, merged into options, banned rejected', async () => {
  const added = await api('/api/model/custom', { method: 'POST', body: { id: 'my-custom-model', name: 'My Custom' } })
  assert.equal(added.status, 200, JSON.stringify(added.json))
  assert.deepEqual(added.json.custom_models, [{ id: 'my-custom-model', name: 'My Custom' }])
  let options = (await api('/api/model/options')).json
  assert.ok(options.providers[0].models.includes('my-custom-model'))
  assert.deepEqual(options.custom_models, [{ id: 'my-custom-model', name: 'My Custom' }])

  const edited = await api('/api/model/custom', { method: 'PUT', body: { id: 'my-custom-model', name: 'Renamed Model' } })
  assert.equal(edited.json.custom_models[0].name, 'Renamed Model')
  const banned = await api('/api/model/custom', { method: 'POST', body: { id: 'gpt-4o-mini', name: 'banned' } })
  assert.equal(banned.json.ok, false)
  assert.match(banned.json.error, /禁用/)

  const removed = await api('/api/model/custom/my-custom-model', { method: 'DELETE' })
  assert.equal(removed.json.ok, true)
  assert.deepEqual(removed.json.custom_models, [])
  options = (await api('/api/model/options')).json
  assert.ok(!options.providers[0].models.includes('my-custom-model'))
})

test('favorites / MoA / refresh persist and survive restart', async () => {
  const fav = await api('/api/model/favorite', { method: 'PUT', body: { model: 'muse-ember-1.1', favorite: true } })
  assert.equal(fav.json.ok, true)
  assert.deepEqual(fav.json.favorites, ['muse-ember-1.1'])
  const unfav = await api('/api/model/favorite', { method: 'PUT', body: { model: 'muse-ember-1.1', favorite: false } })
  assert.deepEqual(unfav.json.favorites, [])
  const bannedFav = await api('/api/model/favorite', { method: 'PUT', body: { model: 'gpt-4o-mini', favorite: true } })
  assert.equal(bannedFav.json.ok, false)
  await api('/api/model/favorite', { method: 'PUT', body: { model: 'deepseek-v4.1-flash', favorite: true } })
  await api('/api/model/custom', { method: 'POST', body: { id: 'persist-model', name: 'Persist' } })

  const moa = await api('/api/model/moa', { method: 'PUT', body: { preset: 'default' } })
  assert.equal(moa.json.ok, true)
  assert.equal(moa.json.moa.preset, 'default')
  assert.deepEqual(moa.json.presets.map(p => p.id), ['default'])
  const badMoa = await api('/api/model/moa', { method: 'PUT', body: { preset: 'nope' } })
  assert.equal(badMoa.json.ok, false)

  const refreshed = await api('/api/model/refresh', { method: 'POST' })
  assert.equal(refreshed.json.ok, true)
  assert.ok(Array.isArray(refreshed.json.providers[0].models))
  assert.ok(refreshed.json.providers[0].models.includes('persist-model'))

  const options = (await api('/api/model/options')).json
  assert.deepEqual(options.favorites, ['deepseek-v4.1-flash'])
  assert.equal(options.moa.preset, 'default')
  assert.deepEqual(options.moa.presets, [{ id: 'default', label: 'MoA: default', models: ['deepseek-v4.1-flash', 'muse-ember-1.1', 'muse-spark-1.2-contributor'] }])

  adapter.flushState()
  const a2 = createReformedAdapter({
    dataDir: path.join(dataDir, 'reformed-adapter'),
    getGatewayConfig: () => ({ url: `http://127.0.0.1:1`, token: 't' })
  })
  try {
    const o2 = await a2.handleApi('GET', '/api/model/options', new URLSearchParams(), undefined)
    assert.deepEqual(o2.favorites, ['deepseek-v4.1-flash'])
    assert.ok(o2.custom_models.some(c => c.id === 'persist-model'))
    assert.equal(o2.moa.preset, 'default')
  } finally {
    await a2.stop()
  }
  await api('/api/model/moa', { method: 'PUT', body: { preset: '' } })
  await api('/api/model/favorite', { method: 'PUT', body: { model: 'deepseek-v4.1-flash', favorite: false } })
  await api('/api/model/custom', { method: 'DELETE', body: { id: 'persist-model' } })
})

test('reasoning: new schema options + config persist + chat request mapping (ultra-max->max, thinking off->none)', async () => {
  const schema = (await api('/api/config/schema')).json.fields
  assert.deepEqual(schema['agent.reasoning_effort'].options, ['', 'none', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max', 'ultra-max'])
  await putConfig({ timezone: '', agent: { reasoning_effort: 'ULTRA-MAX' }, display: { show_reasoning: true } })
  let cfg = (await api('/api/config')).json
  assert.equal(cfg.agent.reasoning_effort, 'ultra-max')
  chatRequests.length = 0
  await chat('推理映射 1')
  assert.equal(chatRequests.at(-1).reasoning_effort, 'max')

  await putConfig({ agent: { reasoning_effort: 'high' } })
  chatRequests.length = 0
  await chat('推理映射 2')
  assert.equal(chatRequests.at(-1).reasoning_effort, 'high')

  await putConfig({ display: { show_reasoning: false } })
  chatRequests.length = 0
  await chat('推理映射 3')
  assert.equal(chatRequests.at(-1).reasoning_effort, 'none')
  const sid = adapter._state.sessions.at(-1).id
  const msgs = (await api(`/api/sessions/${sid}/messages`)).json
  assert.equal(msgs.messages.at(-1).reasoning_content ?? null, null)
  await putConfig({ display: { show_reasoning: true }, agent: { reasoning_effort: 'medium' } })
  cfg = (await api('/api/config')).json
  assert.equal(cfg.display.show_reasoning, true)
  assert.equal(cfg.agent.reasoning_effort, 'medium')
})

test('MoA preset chat queries preset models in parallel non-stream and picks longest reply', async () => {
  await putConfig({ timezone: '' })
  await api('/api/model/moa', { method: 'PUT', body: { preset: 'default' } })
  chatRequests.length = 0
  const sid = await chat('MoA 测试')
  const summary = adapter._state.sessions.find(s => s.id === sid)
  const last = summary.messages.at(-1)
  assert.equal(last.content, moaReplies['muse-ember-1.1'])
  const moaRequests = chatRequests.filter(r => r.stream === false)
  assert.equal(moaRequests.length, 3)
  assert.deepEqual(moaRequests.map(r => r.model).sort(), ['deepseek-v4.1-flash', 'muse-ember-1.1', 'muse-spark-1.2-contributor'])
  await api('/api/model/moa', { method: 'PUT', body: { preset: '' } })
})

test('memory limits truncate SOUL/recall injection and compression settings trim history', async () => {
  const longSoul = '甲'.repeat(600)
  await api('/api/profiles/default/soul', { method: 'PUT', body: { content: longSoul } })
  await putConfig({
    timezone: '',
    model_context_length: 1000,
    memory: { memory_enabled: true, user_profile_enabled: true, memory_char_limit: 100, user_char_limit: 100 },
    compression: { enabled: true, threshold: 0.5, target_ratio: 0.5, protect_last_n: 1 }
  })
  chatRequests.length = 0
  adapter.importLegacyData({
    sessions: Array.from({ length: 5 }, (_, i) => ({
      id: `memory-seed-${i}`,
      title: `记忆条目${i}-${'长'.repeat(75)}`,
      messages: [{ role: 'user', content: '旧主题' }]
    }))
  })
  await chat('记忆上限测试')
  const sys = chatRequests.at(-1).messages[0].content
  assert.match(sys, /已按画像容量上限截断/)
  assert.ok(!sys.includes('甲'.repeat(120)), 'SOUL 注入应按 user_char_limit 截断')
  assert.match(sys, /已按记忆容量上限截断/)

  const created = await adapter.handleRpc('session.create', {})
  const sid = created.session_id
  await chat('第一轮' + '乙'.repeat(600), sid)
  await chat('第二轮' + '丙'.repeat(600), sid)
  chatRequests.length = 0
  await chat('第三轮短问题', sid)
  const sent = JSON.stringify(chatRequests.at(-1).messages)
  assert.ok(!sent.includes('乙'.repeat(50)), 'compression 阈值裁剪应丢弃最早历史')
  assert.ok(sent.includes('第三轮短问题'))
  await putConfig({ model_context_length: 0, memory: { memory_char_limit: 2200, user_char_limit: 1375 }, compression: { threshold: 0.85, protect_last_n: 20 } })
  await api('/api/profiles/default/soul', { method: 'PUT', body: { content: '' } })
})

test('backup export/import restores state+sessions (no env secrets) and rejects bad files', async () => {
  await api('/api/env', { method: 'PUT', body: { key: 'BACKUP_SECRET_KEY', value: 'top-secret-value' } })
  adapter.importLegacyData({
    sessions: [{ id: 'backup-sess-1', title: '备份会话', messages: [{ role: 'user', content: '你好' }, { role: 'assistant', content: '你好呀' }] }],
    config: { approvals: { mode: 'smart', timeout: 77 } },
    model: 'deepseek-v4.1-flash'
  })
  await api('/api/model/favorite', { method: 'PUT', body: { model: 'deepseek-v4.1-flash', favorite: true } })
  await api('/api/model/custom', { method: 'POST', body: { id: 'backup-custom', name: 'Backup Custom' } })

  const exported = (await api('/api/backup/export')).json
  assert.equal(exported.format, 'hermes-reformed-backup')
  assert.equal(exported.version, 1)
  assert.ok(Array.isArray(exported.sessions))
  assert.ok(exported.sessions.some(s => s.id === 'backup-sess-1'))
  assert.equal(exported.config.approvals.mode, 'smart')
  assert.ok(!JSON.stringify(exported).includes('top-secret-value'), '备份不得包含 env 密钥明文')
  assert.ok(!JSON.stringify(exported).includes('BACKUP_SECRET_KEY'), '备份不得包含 env 键')

  // 导入到全新 dataDir 的适配层：恢复会话/配置/收藏/自定义模型，重复导入 skip。
  const freshDir = path.join(dataDir, 'fresh-adapter')
  const fresh = createReformedAdapter({ dataDir: freshDir, getGatewayConfig: () => ({ url: '', token: '' }) })
  try {
    const totalExportSessions = exported.sessions.length
    const first = await fresh.handleApi('POST', '/api/backup/import', new URLSearchParams(), exported)
    assert.equal(first.ok, true)
    assert.equal(first.importedSessions, totalExportSessions)
    assert.ok(first.importedSessions >= 1)
    assert.equal(first.configImported, true)
    assert.equal(first.skippedSessions, 0)
    const fcfg = await fresh.handleApi('GET', '/api/config', new URLSearchParams(), undefined)
    assert.equal(fcfg.approvals.mode, 'smart')
    assert.equal(fcfg.approvals.timeout, 77)
    const fopts = await fresh.handleApi('GET', '/api/model/options', new URLSearchParams(), undefined)
    assert.ok(fopts.favorites.includes('deepseek-v4.1-flash'))
    assert.ok(fopts.custom_models.some(c => c.id === 'backup-custom'))
    const fSessions = await fresh.handleApi('GET', '/api/sessions', new URLSearchParams(), undefined)
    assert.ok(fSessions.sessions.some(s => s.id === 'backup-sess-1'))
    const second = await fresh.handleApi('POST', '/api/backup/import', new URLSearchParams(), exported)
    assert.equal(second.importedSessions, 0)
    assert.equal(second.skippedSessions, totalExportSessions)
  } finally {
    await fresh.stop()
  }

  const bad = await api('/api/backup/import', { method: 'POST', body: { format: 'something-else', version: 1 } })
  assert.equal(bad.status, 400)
  assert.equal(bad.json.ok, false)
  assert.match(bad.json.error, /备份/)

  // migration status 读取 userData/hermes-migration.json 计数
  fs.writeFileSync(path.join(dataDir, 'hermes-migration.json'), JSON.stringify({
    version: 2,
    at: '2026-12-20T14:00:00.000Z',
    dbError: '当前运行时缺少 node:sqlite，无法解析 state.db',
    dbErrorPermanent: true,
    counts: { importedSessions: 4, stateDbSessions: 2, importedSkills: 3, configImported: true }
  }))
  const status = (await api('/api/migration/status')).json
  assert.equal(status.has_marker, true)
  assert.equal(status.counts.stateDbSessions, 2)
  assert.equal(status.db_error, '当前运行时缺少 node:sqlite，无法解析 state.db')
  assert.equal(status.db_error_permanent, true)
  assert.equal(status.last_migrated_at, '2026-12-20T14:00:00.000Z')
  assert.ok(status.sessions_total >= 1)
})

test('settings nav: 21 sections (20 main + about group) all routed; 9 config nav ids match SECTIONS', () => {
  const root = path.resolve(__dirname, '..')
  const nav = fs.readFileSync(path.join(root, 'src/app/settings/nav.ts'), 'utf8')
  const index = fs.readFileSync(path.join(root, 'src/app/settings/index.tsx'), 'utf8')
  const types = fs.readFileSync(path.join(root, 'src/app/settings/types.ts'), 'utf8')
  const constants = fs.readFileSync(path.join(root, 'src/app/settings/constants.ts'), 'utf8')
  const parseItems = block => [...block.matchAll(/\{ id: '([^']+)', label: '([^']+)'/g)].map(m => ({ id: m[1], label: m[2] }))
  const mainStart = nav.indexOf('export const SETTINGS_MAIN_NAV')
  const aboutStart = nav.indexOf('export const SETTINGS_ABOUT_NAV')
  const countStart = nav.indexOf('export const SETTINGS_SECTION_COUNT')
  assert.ok(mainStart > 0 && aboutStart > mainStart && countStart > aboutStart, 'nav.ts blocks not found')
  const main = parseItems(nav.slice(mainStart, aboutStart))
  const about = parseItems(nav.slice(aboutStart, countStart))
  assert.equal(main.length, 20, '主项应为 20 个')
  assert.equal(about.length, 2, '关于组应含 2 个子项')
  assert.equal(main.length + 1, 21, '21 个分区 = 20 主项 + 关于组')
  const allIds = [...main, ...about].map(item => item.id)
  assert.equal(new Set(allIds).size, 22, '22 个可路由视图 id 不重复')
  assert.match(nav, /SETTINGS_SECTION_COUNT = SETTINGS_MAIN_NAV\.length \+ 1/)
  assert.match(nav, /SETTINGS_VIEWS: readonly SettingsView\[\] = \[[\s\S]*SETTINGS_MAIN_NAV\.map[\s\S]*SETTINGS_ABOUT_NAV\.map/)
  assert.ok(!nav.includes('前 10 项是配置分区'), 'nav.ts 注释不应再写错误的「前 10 项是配置分区」')

  const sectionsStart = constants.indexOf('export const SECTIONS')
  const sectionsEnd = constants.indexOf('export interface ModeOption', sectionsStart)
  assert.ok(sectionsStart > 0 && sectionsEnd > sectionsStart, 'SECTIONS block not found')
  const sectionIds = [...constants.slice(sectionsStart, sectionsEnd).matchAll(/\n\s*id: '([^']+)'/g)].map(m => m[1])
  assert.deepEqual(sectionIds, ['model', 'chat', 'appearance', 'workspace', 'safety', 'browser', 'memory', 'voice', 'advanced'])
  const configNavIds = main.filter(item => item.id.startsWith('config:')).map(item => item.id.slice('config:'.length))
  assert.equal(configNavIds.length, 9)
  assert.deepEqual([...configNavIds].sort(), [...sectionIds].sort())

  for (const id of allIds) {
    assert.ok(types.includes(`'${id}'`), `SettingsView 类型缺 ${id}`)
  }
  for (const item of main) {
    if (item.id.startsWith('config:')) continue
    assert.ok(index.includes(`activeView === '${item.id}'`), `settings/index.tsx 缺 ${item.id} 的路由分支`)
  }
  assert.ok(index.includes("activeView === 'about-uninstall'"), '关于组卸载子路由缺失')
  assert.ok(index.includes('SETTINGS_VIEWS'), '设置应使用 SETTINGS_VIEWS 做可路由视图表')
  for (const legacy of ['keys', 'tools', 'mcp']) {
    assert.ok(index.includes(`case '${legacy}':`), `旧版 tab 兼容缺失 ${legacy}`)
  }
  assert.match(index, /case 'about':[\s\S]*return 'about-version'/)
})

test('custom model path route handles encoded slash ids once, rejects trailing segments', async () => {
  const added = await api('/api/model/custom', { method: 'POST', body: { id: 'vendor/model', name: 'Slash Model' } })
  assert.equal(added.json.ok, true)
  const encoded = encodeURIComponent('vendor/model')
  assert.ok(encoded.includes('%2F'))
  const edited = await api(`/api/model/custom/${encoded}`, { method: 'PUT', body: { name: 'Slash Renamed' } })
  assert.equal(edited.status, 200, JSON.stringify(edited.json))
  assert.equal(edited.json.ok, true)
  assert.equal(edited.json.custom_models.find(c => c.id === 'vendor/model')?.name, 'Slash Renamed')

  // 仅解码一次：%252F 解码后是字面量 %2F，不应命中 vendor/model（旧代码二次解码会误命中）。
  const doubleDecode = await api('/api/model/custom/vendor%252Fmodel', { method: 'PUT', body: { name: 'Double Decode Bug' } })
  assert.equal(doubleDecode.json.ok, false)
  assert.equal(doubleDecode.json.error, '自定义模型不存在')
  assert.equal((await api('/api/model/custom')).json.custom_models.find(c => c.id === 'vendor/model')?.name, 'Slash Renamed')

  // 未编码的额外路径段必须拒绝，不能把 vendor 当成 id 操作。
  const trailing = await api('/api/model/custom/vendor/model', { method: 'DELETE' })
  assert.equal(trailing.status, 400)
  assert.equal(trailing.json.ok, false)
  assert.match(trailing.json.error, /多余段/)
  assert.ok((await api('/api/model/custom')).json.custom_models.some(c => c.id === 'vendor/model'))

  const removed = await api(`/api/model/custom/${encoded}`, { method: 'DELETE' })
  assert.equal(removed.json.ok, true)
  assert.equal(removed.json.deleted, 'vendor/model')
})

test('availableModelIds propagates gateway-unreachable distinctly instead of claiming model missing', async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'reformed-unreachable-'))
  const a2 = createReformedAdapter({
    dataDir: dir,
    getGatewayConfig: () => ({ url: 'http://127.0.0.1:1', token: 't' })
  })
  try {
    const added = await a2.handleApi('POST', '/api/model/custom', new URLSearchParams(), { id: 'offline-custom', name: 'Offline' })
    assert.equal(added.ok, true)
    // 旧实现在 fetch 失败时吞掉错误，会把自定义模型当成有效列表并返回 ok:true。
    const set = await a2.handleApi('POST', '/api/model/set', new URLSearchParams(), { scope: 'main', model: 'offline-custom' })
    assert.equal(set.ok, false)
    assert.match(set.error, /网关不可达/)
    assert.doesNotMatch(set.error, /网关没有模型/)
    const cfg = await a2.handleApi('PUT', '/api/config', new URLSearchParams(), { config: { model: 'offline-custom' } })
    assert.equal(cfg.ok, false)
    assert.match(cfg.error, /网关不可达/)
    const slash = await a2.handleRpc('slash.exec', { command: '/model offline-custom --global' })
    assert.match(slash.output, /网关不可达/)
  } finally {
    await a2.stop()
    fs.rmSync(dir, { recursive: true, force: true })
  }
})

test('backup export strips mcp_servers env/headers and secret-like config values', async () => {
  const put = await api('/api/config', {
    method: 'PUT',
    body: {
      config: {
        mcp_servers: {
          fs: {
            command: 'npx',
            args: ['-y', 'server'],
            env: { API_KEY: 'mcp-env-secret-123' },
            headers: { Authorization: 'Bearer mcp-header-secret' }
          },
          authserver: { command: 'x', token: 'mcp-token-secret' }
        },
        browser: { user_agent: 'Bearer sk-config-leak-999999' },
        agent: { service_tier: 'standard' }
      }
    }
  })
  assert.equal(put.status, 200, JSON.stringify(put.json))
  const exported = (await api('/api/backup/export')).json
  const serialized = JSON.stringify(exported)
  for (const secret of ['mcp-env-secret-123', 'mcp-header-secret', 'mcp-token-secret', 'sk-config-leak-999999']) {
    assert.ok(!serialized.includes(secret), `备份不得包含配置密钥：${secret}`)
  }
  assert.equal(exported.config.mcp_servers.fs.command, 'npx')
  assert.deepEqual(exported.config.mcp_servers.fs.args, ['-y', 'server'])
  assert.equal(exported.config.mcp_servers.fs.env, undefined)
  assert.equal(exported.config.mcp_servers.fs.headers, undefined)
  assert.equal(exported.config.mcp_servers.authserver.token, undefined)
  assert.equal(exported.config.agent.service_tier, 'standard')
  assert.ok(!exported.config.browser.user_agent.includes('sk-config-leak-999999'))
  const cleanup = await api('/api/config', { method: 'PUT', body: { config: { mcp_servers: {}, browser: { user_agent: '' } } } })
  assert.equal(cleanup.json.ok, true)
})

test('backup import merges cronJobs by id (keeps local, overwrites same id, reports skipped/overwritten)', async () => {
  const dir = path.join(dataDir, 'cron-merge')
  const a2 = createReformedAdapter({ dataDir: dir, getGatewayConfig: () => ({ url: '', token: '' }) })
  try {
    const keep = await a2.handleApi('POST', '/api/cron/jobs', new URLSearchParams(), { id: 'keep-local', prompt: 'keep', schedule: '0 1 * * *' })
    const overlap = await a2.handleApi('POST', '/api/cron/jobs', new URLSearchParams(), { id: 'overlap', prompt: 'old', schedule: '0 2 * * *' })
    assert.equal(keep.id, 'keep-local')
    assert.equal(overlap.id, 'overlap')
    const result = await a2.handleApi('POST', '/api/backup/import', new URLSearchParams(), {
      format: 'hermes-reformed-backup',
      version: 1,
      cronJobs: [
        { id: 'overlap', prompt: 'new prompt', schedule: '0 3 * * *', enabled: true },
        { id: 'new-job', prompt: 'new', schedule: '0 4 * * *', enabled: true },
        null,
        { id: 'bad-job', prompt: '', schedule: '0 5 * * *' }
      ]
    })
    assert.equal(result.ok, true)
    assert.equal(result.cronJobsAdded, 1)
    assert.equal(result.cronJobsOverwritten, 1)
    assert.equal(result.cronJobsSkipped, 2)
    const jobs = await a2.handleApi('GET', '/api/cron/jobs', new URLSearchParams(), undefined)
    assert.deepEqual(jobs.map(j => j.id).sort(), ['keep-local', 'new-job', 'overlap'])
    assert.equal(jobs.find(j => j.id === 'overlap').prompt, 'new prompt')
    assert.equal(jobs.find(j => j.id === 'keep-local').prompt, 'keep')
  } finally {
    await a2.stop()
    fs.rmSync(dir, { recursive: true, force: true })
  }
  // UI 消息必须带上定时任务的 skipped/overwritten 计数
  const ui = fs.readFileSync(path.resolve(__dirname, '../src/app/settings/backup-settings.tsx'), 'utf8')
  assert.match(ui, /cronJobsOverwritten/)
  assert.match(ui, /cronJobsSkipped/)
  assert.match(ui, /定时任务新增/)
})

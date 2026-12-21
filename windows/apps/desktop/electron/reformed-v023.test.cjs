'use strict'
// v0.2.3: 安全与审批生效、密钥脱敏、state.db 真实导入、技能/工具集/OAuth 诚实响应、
// 模型持久化与内置 fallback 链、与官方 Hermes 共存的独立应用身份。
const assert = require('node:assert/strict')
const fs = require('node:fs')
const http = require('node:http')
const os = require('node:os')
const path = require('node:path')
const { test, before, after } = require('node:test')
const { createReformedAdapter, MODEL_CHAIN, catastrophicCommandMatch, redactSecretsText, approvalPolicyPrompt } = require('./reformed-adapter.cjs')
const { readStateDbSessions, readMigratedConfig, readMigratedSkills, readMigratedMemory } = require('./migrate.cjs')

let mock, adapter, info, dataDir
const chatRequests = []
let lastUserText = ''

function sse(res, obj) { res.write(`data: ${JSON.stringify(obj)}\n\n`) }

before(async () => {
  mock = http.createServer((req, res) => {
    const url = new URL(req.url, 'http://127.0.0.1')
    if (url.pathname === '/v1/models') {
      res.writeHead(200, { 'Content-Type': 'application/json' })
      res.end(JSON.stringify({ data: [{ id: 'deepseek-v4.1-flash' }, { id: 'muse-ember-1.1' }, { id: 'muse-spark-1.2-contributor' }, { id: 'muse-spark-1.3-contributor' }] }))
      return
    }
    if (url.pathname === '/v1/chat/completions' && req.method === 'POST') {
      const chunks = []
      req.on('data', c => chunks.push(c))
      req.on('end', () => {
        const body = JSON.parse(Buffer.concat(chunks).toString('utf8'))
        chatRequests.push(body)
        lastUserText = [...body.messages].reverse().find(m => m.role === 'user')?.content || ''
        res.writeHead(200, { 'Content-Type': 'text/event-stream' })
        if (lastUserText.includes('执行灾难命令')) {
          sse(res, { choices: [{ delta: { tool_calls: [{ index: 0, id: 'call-1', function: { name: 'terminal', arguments: '{"command":"rm -rf /"}' } }] } }] })
          sse(res, { choices: [{ delta: {}, finish_reason: 'tool_calls' }] })
          res.end('data: [DONE]\n\n')
          return
        }
        sse(res, { choices: [{ delta: { content: '好的，已处理。' } }] })
        sse(res, { choices: [{ delta: {}, finish_reason: 'stop' }], usage: { prompt_tokens: 3, completion_tokens: 2 } })
        res.end('data: [DONE]\n\n')
      })
      return
    }
    res.writeHead(404); res.end('{}')
  })
  await new Promise(r => mock.listen(0, '127.0.0.1', r))
  dataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'reformed-v023-'))
  adapter = createReformedAdapter({ dataDir, version: '0.2.3-test', getGatewayConfig: () => ({ url: `http://127.0.0.1:${mock.address().port}`, token: 't' }) })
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

async function chat(text, sessionId) {
  const created = sessionId ? { session_id: sessionId } : await adapter.handleRpc('session.create', {})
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

test('安全与审批：schema 字段齐全、PUT 回写持久、默认 manual', async () => {
  const schema = (await api('/api/config/schema')).json.fields
  for (const key of [
    'approvals.mode', 'approvals.timeout', 'approvals.mcp_reload_confirm', 'command_allowlist',
    'security.redact_secrets', 'security.allow_private_urls', 'browser.allow_private_urls',
    'browser.auto_local_for_private_urls', 'checkpoints.enabled'
  ]) {
    assert.ok(schema[key], `schema 缺 ${key}`)
  }
  assert.equal(schema['approvals.mode'].type, 'select')
  assert.deepEqual(schema['approvals.mode'].options, ['manual', 'smart', 'yolo'])
  assert.equal(schema['approvals.timeout'].type, 'number')
  assert.equal(schema['command_allowlist'].type, 'list')
  assert.equal(schema['security.redact_secrets'].type, 'boolean')
  const defaults = (await api('/api/config/defaults')).json
  assert.equal(defaults.approvals.mode, 'manual')
  assert.equal(defaults.approvals.timeout, 120)
  assert.equal(defaults.approvals.mcp_reload_confirm, true)
  assert.deepEqual(defaults.command_allowlist, [])
  assert.equal(defaults.security.redact_secrets, true)
  assert.equal(defaults.security.allow_private_urls, false)
  assert.equal(defaults.browser.allow_private_urls, false)
  assert.equal(defaults.browser.auto_local_for_private_urls, true)
  assert.equal(defaults.checkpoints.enabled, true)

  await putConfig({
    approvals: { mode: 'smart', timeout: 90, mcp_reload_confirm: false },
    command_allowlist: ['git status', 'ls -la'],
    security: { redact_secrets: true, allow_private_urls: true },
    browser: { allow_private_urls: true, auto_local_for_private_urls: false },
    checkpoints: { enabled: false }
  })
  const cfg = (await api('/api/config')).json
  assert.equal(cfg.approvals.mode, 'smart')
  assert.equal(cfg.approvals.timeout, 90)
  assert.equal(cfg.approvals.mcp_reload_confirm, false)
  assert.deepEqual(cfg.command_allowlist, ['git status', 'ls -la'])
  assert.equal(cfg.security.allow_private_urls, true)
  assert.equal(cfg.browser.allow_private_urls, true)
  assert.equal(cfg.browser.auto_local_for_private_urls, false)
  assert.equal(cfg.checkpoints.enabled, false)
  // 非法模式回落 manual，字符串白名单按逗号拆分
  await putConfig({ approvals: { mode: 'off' }, command_allowlist: 'npm test, git diff' })
  const cfg2 = (await api('/api/config')).json
  assert.equal(cfg2.approvals.mode, 'manual')
  assert.deepEqual(cfg2.command_allowlist, ['npm test', 'git diff'])
  // 落盘重启读回
  adapter.flushState()
  const a2 = createReformedAdapter({ dataDir, getGatewayConfig: () => ({ url: `http://127.0.0.1:${mock.address().port}`, token: 't' }) })
  try {
    const cfg3 = await a2.handleApi('GET', '/api/config', new URLSearchParams(), undefined)
    assert.equal(cfg3.approvals.timeout, 90)
    assert.deepEqual(cfg3.command_allowlist, ['npm test', 'git diff'])
    assert.equal(cfg3.checkpoints.enabled, false)
  } finally { await a2.stop() }
})

test('审批策略注入系统提示：manual/smart/yolo 文案、白名单、私有 URL 策略', async () => {
  assert.match(approvalPolicyPrompt({ approvals: { mode: 'yolo' } }), /审批模式 yolo/)
  assert.match(approvalPolicyPrompt({ approvals: { mode: 'yolo' } }), /rm -rf \/.*mkfs.*fork bomb/s)
  assert.match(approvalPolicyPrompt({ approvals: { mode: 'manual' } }), /必须先向用户说明并询问/)
  assert.match(approvalPolicyPrompt({ approvals: { mode: 'smart' } }), /只读.*安全操作可自动执行/s)
  await putConfig({ timezone: '', approvals: { mode: 'manual', timeout: 120, mcp_reload_confirm: true }, command_allowlist: ['git status'], security: { allow_private_urls: true } })
  chatRequests.length = 0
  await chat('审批策略检查')
  const sys = chatRequests[0].messages[0].content
  assert.match(sys, /审批模式 manual/)
  assert.match(sys, /灾难性命令拒绝清单/)
  assert.match(sys, /rm -rf \//)
  assert.match(sys, /mkfs/)
  assert.match(sys, /fork bomb/)
  assert.match(sys, /命令白名单（无需询问即可执行）：git status/)
  assert.match(sys, /私有\/本地 URL 访问：允许/)
  await putConfig({ approvals: { mode: 'yolo' }, command_allowlist: [] })
  chatRequests.length = 0
  await chat('YOLO 策略检查')
  assert.match(chatRequests[0].messages[0].content, /审批模式 yolo/)
})

test('灾难性工具调用被适配层拦截（不发 tool.complete，回复注明已阻止）', async () => {
  assert.equal(catastrophicCommandMatch('rm -rf /'), 'rm -rf /')
  assert.equal(catastrophicCommandMatch('rm -rf /* --no-preserve-root'), 'rm -rf /')
  assert.equal(catastrophicCommandMatch('dd if=/dev/zero of=/dev/sda'), 'dd 写入块设备')
  assert.equal(catastrophicCommandMatch('mkfs.ext4 /dev/sdb1'), 'mkfs')
  const bomb = [' :()', '{ :', '|: & }', '; :'].join(' ')
  assert.equal(catastrophicCommandMatch(bomb), 'fork bomb')
  assert.equal(catastrophicCommandMatch('shutdown -h now'), 'shutdown/reboot')
  assert.equal(catastrophicCommandMatch('format C:'), '格式化磁盘')
  assert.equal(catastrophicCommandMatch('rm -rf ./build'), null)
  adapter._state.sessions.length = 0
  await chat('执行灾难命令')
  const sid = adapter._state.sessions[0].id
  const msgs = await api(`/api/sessions/${sid}/messages`)
  const last = msgs.json.messages.at(-1)
  assert.match(last.content, /安全策略已阻止工具调用 terminal：rm -rf \//)
})

test('security.redact_secrets：保存的会话消息与日志脱敏；关闭后不脱敏', async () => {
  assert.equal(redactSecretsText('key sk-abcdef123456789 and Bearer abcdefghijklmnop'), 'key sk-•••• and Bearer ••••')
  await putConfig({ security: { redact_secrets: true, allow_private_urls: false } })
  const secretUser = '我的密钥是 sk-verysecret123456789 和 Bearer supersecrettoken123'
  const sid = await chat(secretUser)
  const s = adapter._state.sessions.find(x => x.id === sid)
  const storedUser = s.messages.find(m => m.role === 'user' && m.content.includes('密钥'))
  assert.ok(!storedUser.content.includes('sk-verysecret123456789'))
  assert.ok(!storedUser.content.includes('supersecrettoken123'))
  assert.match(storedUser.content, /sk-••••/)
  const raw = fs.readFileSync(path.join(dataDir, 'state.json'), 'utf8')
  assert.ok(!raw.includes('sk-verysecret123456789'))
  assert.ok(!raw.includes('supersecrettoken123'))
  const logs = (await api('/api/logs?lines=50')).json.lines.join('\n')
  assert.ok(!logs.includes('sk-verysecret123456789'))
  // 发送给网关的历史也已脱敏
  const lastReq = chatRequests.at(-1)
  assert.ok(!JSON.stringify(lastReq.messages).includes('sk-verysecret123456789'))

  await putConfig({ security: { redact_secrets: false, allow_private_urls: false } })
  const sid2 = await chat('明文 sk-plainsecret999999 Bearer plaintokenabcdefgh')
  const s2 = adapter._state.sessions.find(x => x.id === sid2)
  const u2 = s2.messages.find(m => m.role === 'user' && m.content.includes('明文'))
  assert.ok(u2.content.includes('sk-plainsecret999999'))
  await putConfig({ security: { redact_secrets: true, allow_private_urls: false } })
})

test('模型选项兜底链、/api/model/set 写 state.model+config.model 且下一轮聊天使用它', async () => {
  const options = (await api('/api/model/options')).json
  assert.equal(options.provider, 'reformed')
  assert.deepEqual(options.providers[0].models.slice(0, 4), [...MODEL_CHAIN])
  await adapter.handleRpc('slash.exec', { command: '/model deepseek-v4.1-flash --global' })
  assert.equal(adapter._state.model, 'deepseek-v4.1-flash')
  const set = await api('/api/model/set', { method: 'POST', body: { scope: 'main', provider: 'reformed', model: 'muse-ember-1.1' } })
  assert.equal(set.json.ok, true)
  assert.equal(adapter._state.model, 'muse-ember-1.1')
  assert.equal(adapter._state.config.model, 'muse-ember-1.1')
  chatRequests.length = 0
  await chat('模型持久化验证')
  assert.equal(chatRequests[0].model, 'muse-ember-1.1')
  // 通过 slash.exec 带 --global 切换也写全局（聊天输入框下拉走此路径）
  const created = await adapter.handleRpc('session.create', {})
  await adapter.handleRpc('slash.exec', { session_id: created.session_id, command: '/model deepseek-v4.1-flash --provider reformed --global' })
  assert.equal(adapter._state.model, 'deepseek-v4.1-flash')
  assert.equal(adapter._state.config.model, 'deepseek-v4.1-flash')
  chatRequests.length = 0
  await chat('全局模型验证')
  assert.equal(chatRequests[0].model, 'deepseek-v4.1-flash')
})

test('网关不可达时 model/options 返回内置模型链兜底', async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'reformed-v023-offline-'))
  const a2 = createReformedAdapter({ dataDir: dir, getGatewayConfig: () => ({ url: 'http://127.0.0.1:1', token: 't' }) })
  try {
    const out = await a2.handleApi('GET', '/api/model/options', new URLSearchParams(), undefined)
    assert.equal(out.providers[0].models[0], MODEL_CHAIN[0])
    assert.ok(out.providers[0].models.length >= MODEL_CHAIN.length)
    assert.ok(out.providers[0].warning)
  } finally { await a2.stop(); fs.rmSync(dir, { recursive: true, force: true }) }
})

test('技能与工具集：导入技能、启停持久、工具集列表与开关持久、提供方诚实报错', async () => {
  const legacy = adapter.importLegacyData({
    skills: [
      { name: 'demo-skill', description: '演示技能', category: 'demo', enabled: true },
      { name: 'other-skill', description: '另一个', category: 'demo', enabled: true }
    ],
    config: { approvals: { mode: 'smart' } },
    model: 'deepseek-v4.1-flash'
  })
  assert.equal(legacy.skillsAdded, 2)
  assert.equal(legacy.configImported, true)
  let skills = (await api('/api/skills')).json
  assert.equal(skills.length, 2)
  const toggle = await api('/api/skills/toggle', { method: 'PUT', body: { name: 'demo-skill', enabled: false } })
  assert.deepEqual(toggle.json, { ok: true, name: 'demo-skill', enabled: false })
  const missing = await api('/api/skills/toggle', { method: 'PUT', body: { name: 'nope', enabled: false } })
  assert.equal(missing.json.ok, false)
  let toolsets = (await api('/api/tools/toolsets')).json
  assert.ok(toolsets.length >= 10)
  assert.ok(toolsets.every(t => typeof t.name === 'string' && Array.isArray(t.tools) && typeof t.enabled === 'boolean'))
  const off = await api('/api/tools/toolsets/web', { method: 'PUT', body: { enabled: false } })
  assert.deepEqual(off.json, { ok: true, name: 'web', enabled: false })
  const cfg = (await api('/api/config')).json
  assert.ok(!cfg.toolsets.includes('web'))
  const tc = await api('/api/tools/toolsets/web/config')
  assert.equal(tc.status, 200)
  assert.deepEqual(tc.json, { name: 'web', has_category: false, providers: [] })
  const prov = await api('/api/tools/toolsets/web/provider', { method: 'PUT', body: { provider: 'x' } })
  assert.equal(prov.json.ok, false)
  assert.match(prov.json.error, /仅保存工具集启用状态/)
  // 重启后技能/工具集开关还在
  adapter.flushState()
  const a2 = createReformedAdapter({ dataDir, getGatewayConfig: () => ({ url: 'http://127.0.0.1:1', token: 't' }) })
  try {
    skills = await a2.handleApi('GET', '/api/skills', new URLSearchParams(), undefined)
    assert.equal(skills.find(s => s.name === 'demo-skill').enabled, false)
    toolsets = await a2.handleApi('GET', '/api/tools/toolsets', new URLSearchParams(), undefined)
    assert.equal(toolsets.find(t => t.name === 'web').enabled, false)
  } finally { await a2.stop() }
})

test('state.db 真实导入：fixture 解析、去重、用量/标题/时间保留、可见于 UI 会话接口', async () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'hermes-state-fixture-'))
  try {
    const home = path.join(root, 'home')
    fs.mkdirSync(home, { recursive: true })
    const dbPath = path.join(home, 'state.db')
    const { DatabaseSync } = require('node:sqlite')
    const db = new DatabaseSync(dbPath)
    db.exec(`
      CREATE TABLE sessions (
        id TEXT PRIMARY KEY, title TEXT, model TEXT, cwd TEXT,
        started_at REAL, last_activity_at REAL, ended_at REAL,
        message_count INTEGER, tool_call_count INTEGER,
        input_tokens INTEGER, output_tokens INTEGER, cache_read_tokens INTEGER,
        reasoning_tokens INTEGER, api_call_count INTEGER
      );
      CREATE TABLE messages (
        id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT, role TEXT,
        content TEXT, reasoning_content TEXT, timestamp REAL
      );
    `)
    const insS = db.prepare('INSERT INTO sessions VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?)')
    insS.run('db-sess-1', '数据库旧会话', 'deepseek-v4.1-flash', '/tmp/proj', 1700000000, 1700000300, null, 2, 1, 1234, 567, 1000, 12, 3)
    insS.run('db-sess-2', '只有推理的会话', 'muse-ember-1.1', null, 1700000400, 1700000500, null, 1, 0, 10, 20, 0, 0, 1)
    const insM = db.prepare('INSERT INTO messages (session_id, role, content, reasoning_content, timestamp) VALUES (?,?,?,?,?)')
    insM.run('db-sess-1', 'user', '导入的问题', null, 1700000010)
    insM.run('db-sess-1', 'assistant', '导入的回答', '思考内容', 1700000020)
    insM.run('db-sess-1', 'tool', '{"ok":true}', null, 1700000030)
    insM.run('db-sess-2', 'user', '', '只有推理', 1700000410)
    db.close()

    const beforeDb = fs.readFileSync(dbPath)
    const parsed = await readStateDbSessions(dbPath)
    assert.ok(beforeDb.equals(fs.readFileSync(dbPath)), '源 state.db 必须保持字节不变')
    assert.equal(parsed.error, null)
    assert.equal(parsed.sessions.length, 2)
    assert.equal(parsed.messages, 4)
    const one = parsed.sessions.find(s => s.id === 'db-sess-1')
    assert.equal(one.title, '数据库旧会话')
    assert.equal(one.model, 'deepseek-v4.1-flash')
    assert.equal(one.started_at, 1700000000)
    assert.equal(one.last_active, 1700000300)
    assert.deepEqual(one.usage, { input: 1234, output: 567, cached: 1000, reasoning: 12, calls: 3 })
    assert.deepEqual(one.messages.map(m => m.role), ['user', 'assistant', 'tool'])

    const a3 = createReformedAdapter({ dataDir: path.join(root, 'adapter'), getGatewayConfig: () => ({ url: '', token: '' }) })
    const first = a3.importLegacyData({ sessions: parsed.sessions })
    assert.equal(first.importedSessions, 2)
    const second = a3.importLegacyData({ sessions: parsed.sessions })
    assert.equal(second.importedSessions, 0)
    assert.equal(second.skippedSessions, 2)
    const list = await a3.handleApi('GET', '/api/sessions', new URLSearchParams(), undefined)
    const row = list.sessions.find(s => s.id === 'db-sess-1')
    assert.ok(row)
    assert.equal(row.title, '数据库旧会话')
    assert.equal(row.message_count, 3)
    assert.equal(row.input_tokens, 1234)
    assert.equal(row.output_tokens, 567)
    const msgs = await a3.handleApi('GET', '/api/sessions/db-sess-1/messages', new URLSearchParams(), undefined)
    assert.equal(msgs.messages[1].content, '导入的回答')
    assert.equal(msgs.messages[1].reasoning_content, '思考内容')
    await a3.stop()
  } finally {
    fs.rmSync(root, { recursive: true, force: true })
  }
})

test('config.yaml / 技能 / 记忆迁移解析', async () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'hermes-migrate-extra-'))
  try {
    const home = path.join(root, 'home')
    fs.mkdirSync(path.join(home, 'skills', 'dev', 'demo'), { recursive: true })
    fs.mkdirSync(path.join(home, 'memory'), { recursive: true })
    fs.writeFileSync(path.join(home, 'config.yaml'), [
      'model:',
      '  default: "deepseek-v4.1-flash"',
      'approvals:',
      '  mode: smart',
      '  timeout: 77',
      '  mcp_reload_confirm: false',
      'command_allowlist:',
      '  - git status',
      '  - ls',
      'security:',
      '  redact_secrets: true',
      '  allow_private_urls: true',
      'browser:',
      '  allow_private_urls: true',
      '  auto_local_for_private_urls: false',
      'checkpoints:',
      '  enabled: false',
      'timezone: "Asia/Shanghai"',
      ''
    ].join('\n'))
    fs.writeFileSync(path.join(home, 'skills', 'dev', 'demo', 'SKILL.md'), '---\nname: demo\ndescription: "演示技能"\nmetadata:\n  hermes:\n    category: dev\n---\n# Demo\n')
    fs.writeFileSync(path.join(home, 'SOUL.md'), '人格说明')
    fs.writeFileSync(path.join(home, 'memory', 'MEMORY.md'), '记忆条目')
    const cfg = await readMigratedConfig(home)
    assert.equal(cfg.model, 'deepseek-v4.1-flash')
    assert.equal(cfg.config.approvals.mode, 'smart')
    assert.equal(cfg.config.approvals.timeout, 77)
    assert.equal(cfg.config.approvals.mcp_reload_confirm, false)
    assert.deepEqual(cfg.config.command_allowlist, ['git status', 'ls'])
    assert.equal(cfg.config.security.redact_secrets, true)
    assert.equal(cfg.config.browser.auto_local_for_private_urls, false)
    assert.equal(cfg.config.checkpoints.enabled, false)
    assert.equal(cfg.config.timezone, 'Asia/Shanghai')
    const skills = await readMigratedSkills(home)
    assert.equal(skills.skills.length, 1)
    assert.deepEqual(skills.skills[0], { name: 'demo', description: '演示技能', category: 'dev', enabled: true })
    const memory = await readMigratedMemory(home)
    assert.equal(memory.files, 2)
    assert.match(memory.soul, /人格说明/)
    assert.match(memory.soul, /记忆条目/)
  } finally { fs.rmSync(root, { recursive: true, force: true }) }
})

test('与官方 Hermes 共存：独立 appId/productName/executableName，main 先设独立 userData 再读路径', () => {
  const root = path.resolve(__dirname, '..')
  const pkg = JSON.parse(fs.readFileSync(path.join(root, 'package.json'), 'utf8'))
  assert.equal(pkg.build.appId, 'com.victor.hermes-reformed')
  assert.equal(pkg.build.productName, 'Hermes Reformed')
  assert.equal(pkg.build.executableName, 'Hermes Reformed')
  assert.equal(pkg.build.nsis.shortcutName, 'Hermes Reformed')
  const main = fs.readFileSync(path.join(root, 'electron/main.cjs'), 'utf8')
  assert.match(main, /const APP_NAME = 'Hermes Reformed'/)
  assert.match(main, /app\.setName\(APP_NAME\)/)
  assert.match(main, /path\.join\(app\.getPath\('appData'\), APP_NAME\)/)
  const top = main.slice(0, main.indexOf('const DESKTOP_CONNECTION_CONFIG_PATH'))
  assert.ok(top.includes("app.setPath('userData', separatedUserData)"), 'userData 必须在首次 getPath(userData) 前设置')
  assert.match(main, /HERMES_DESKTOP_USER_DATA_DIR/)
})

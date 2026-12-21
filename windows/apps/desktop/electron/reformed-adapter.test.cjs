'use strict'
// 适配层单元测试：本地 mock Reformed 网关（/v1/models + /v1/chat/completions SSE），
// 验证 REST 形状、WS JSON-RPC 聊天流、会话持久化与未配置网关时的降级。
// 运行：node --test electron/reformed-adapter.test.cjs
const assert = require('node:assert/strict')
const fs = require('node:fs')
const http = require('node:http')
const os = require('node:os')
const path = require('node:path')
const { test, before, after } = require('node:test')
const { createReformedAdapter, gatewayV1Base } = require('./reformed-adapter.cjs')

let mock
let mockPort
let adapter
let info
let dataDir
let gatewayConfig = { url: '', token: '' }
const chatRequests = []

function sse(res, obj) {
  res.write(`data: ${JSON.stringify(obj)}\n\n`)
}

before(async () => {
  mock = http.createServer((req, res) => {
    const url = new URL(req.url, 'http://127.0.0.1')
    if (url.pathname === '/v1/models') {
      assert.equal(req.headers.authorization, 'Bearer test-token')
      res.writeHead(200, { 'Content-Type': 'application/json' })
      res.end(JSON.stringify({ object: 'list', data: [{ id: 'mock-model-a' }, { id: 'mock-model-b' }] }))
      return
    }
    if (url.pathname === '/v1/chat/completions' && req.method === 'POST') {
      const chunks = []
      req.on('data', c => chunks.push(c))
      req.on('end', () => {
        const body = JSON.parse(Buffer.concat(chunks).toString('utf8'))
        chatRequests.push(body)
        assert.equal(req.headers.authorization, 'Bearer test-token')
        assert.equal(body.stream, true)
        res.writeHead(200, { 'Content-Type': 'text/event-stream' })
        const lastUser = [...body.messages].reverse().find(m => m.role === 'user')?.content || ''
        if (lastUser.includes('慢')) {
          sse(res, { choices: [{ delta: { content: '慢' } }] })
          const timer = setTimeout(() => {
            sse(res, { choices: [{ delta: { content: '完了' } }] })
            res.end('data: [DONE]\n\n')
          }, 5000)
          req.on('close', () => clearTimeout(timer))
          return
        }
        sse(res, { choices: [{ delta: { reasoning_content: '想一想' } }] })
        sse(res, { choices: [{ delta: { content: '你好' } }] })
        sse(res, { choices: [{ delta: { content: '，世界' } }] })
        sse(res, {
          choices: [{ delta: {}, finish_reason: 'stop' }],
          usage: { prompt_tokens: 11, completion_tokens: 7, total_tokens: 18 }
        })
        res.end('data: [DONE]\n\n')
      })
      return
    }
    res.writeHead(404)
    res.end('{}')
  })
  await new Promise(r => mock.listen(0, '127.0.0.1', r))
  mockPort = mock.address().port
  gatewayConfig = { url: `http://127.0.0.1:${mockPort}`, token: 'test-token' }
  dataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'reformed-adapter-'))
  adapter = createReformedAdapter({ dataDir, getGatewayConfig: () => gatewayConfig, version: '0.2.0-test' })
  info = await adapter.start()
})

after(async () => {
  await adapter.stop()
  await new Promise(r => mock.close(r))
  fs.rmSync(dataDir, { recursive: true, force: true })
})

async function api(pathname, options = {}) {
  const res = await fetch(`${info.baseUrl}${pathname}`, {
    method: options.method || 'GET',
    headers: { 'Content-Type': 'application/json', 'X-Hermes-Session-Token': info.token },
    body: options.body === undefined ? undefined : JSON.stringify(options.body)
  })
  const json = await res.json().catch(() => null)
  return { status: res.status, json }
}

function connectWs() {
  return new Promise((resolve, reject) => {
    const ws = new WebSocket(info.wsUrl)
    const events = []
    const pending = new Map()
    let nextId = 0
    ws.addEventListener('message', ev => {
      const frame = JSON.parse(String(ev.data))
      if (frame.id !== undefined && frame.id !== null) {
        const p = pending.get(frame.id)
        if (p) {
          pending.delete(frame.id)
          if (frame.error) p.reject(new Error(frame.error.message))
          else p.resolve(frame.result)
        }
      } else if (frame.method === 'event') {
        events.push(frame.params)
        for (const waiter of [...waiters]) {
          if (waiter.pred(frame.params)) {
            waiters.delete(waiter)
            waiter.resolve(frame.params)
          }
        }
      }
    })
    const waiters = new Set()
    ws.addEventListener('open', () =>
      resolve({
        ws,
        events,
        request(method, params = {}) {
          const id = ++nextId
          return new Promise((res, rej) => {
            pending.set(id, { resolve: res, reject: rej })
            ws.send(JSON.stringify({ jsonrpc: '2.0', id, method, params }))
          })
        },
        waitEvent(pred, timeoutMs = 5000) {
          const existing = events.find(pred)
          if (existing) return Promise.resolve(existing)
          return new Promise((res, rej) => {
            const waiter = { pred, resolve: res }
            waiters.add(waiter)
            setTimeout(() => {
              waiters.delete(waiter)
              rej(new Error('等待事件超时'))
            }, timeoutMs)
          })
        }
      })
    )
    ws.addEventListener('error', reject)
  })
}

test('gatewayV1Base 规范化', () => {
  assert.equal(gatewayV1Base('http://127.0.0.1:9120'), 'http://127.0.0.1:9120/v1')
  assert.equal(gatewayV1Base('https://example.com/v1/'), 'https://example.com/v1')
  assert.equal(gatewayV1Base('https://example.com/prefix'), 'https://example.com/prefix/v1')
  assert.equal(gatewayV1Base(''), '')
  assert.equal(gatewayV1Base('ftp://x'), '')
})

test('模型接口走网关 /v1/models', async () => {
  const options = await api('/api/model/options')
  assert.equal(options.status, 200)
  assert.equal(options.json.provider, 'reformed')
  assert.deepEqual(options.json.providers[0].models, ['mock-model-a', 'mock-model-b'])
  assert.equal(options.json.model, 'mock-model-a')
  const set = await api('/api/model/set', { method: 'POST', body: { scope: 'main', provider: 'reformed', model: 'mock-model-b' } })
  assert.deepEqual(set.json, { ok: true, provider: 'reformed', model: 'mock-model-b', scope: 'main' })
  const infoRes = await api('/api/model/info')
  assert.equal(infoRes.json.model, 'mock-model-b')
  await api('/api/model/set', { method: 'POST', body: { scope: 'main', provider: 'reformed', model: 'mock-model-a' } })
})

test('REST 形状：status/config/env/空功能/analytics/logs', async () => {
  const status = await api('/api/status')
  assert.equal(status.json.gateway_running, true)
  assert.equal(status.json.version, '0.2.0-test')
  assert.equal(typeof status.json.active_sessions, 'number')

  const config = await api('/api/config')
  assert.equal(typeof config.json.terminal.cwd, 'string')
  const schema = await api('/api/config/schema')
  assert.ok(schema.json.fields['terminal.cwd'])
  const defaults = await api('/api/config/defaults')
  assert.ok(defaults.json.display)

  await api('/api/env', { method: 'PUT', body: { key: 'FOO_KEY', value: 'secret-value' } })
  const env = await api('/api/env')
  assert.equal(env.json.FOO_KEY.is_set, true)
  assert.equal(env.json.FOO_KEY.redacted_value, '••••')
  const reveal = await api('/api/env/reveal', { method: 'POST', body: { key: 'FOO_KEY' } })
  assert.equal(reveal.json.value, 'secret-value')

  assert.ok(Array.isArray((await api('/api/skills')).json))
  const toolsetsRes = await api('/api/tools/toolsets')
  assert.ok(Array.isArray(toolsetsRes.json) && toolsetsRes.json.length > 0)
  const platformsRes = await api('/api/messaging/platforms')
  assert.ok(Array.isArray(platformsRes.json.platforms) && platformsRes.json.platforms.length > 0)
  const oauthRes = await api('/api/providers/oauth')
  assert.ok(Array.isArray(oauthRes.json.providers) && oauthRes.json.providers.length > 0)
  assert.ok(oauthRes.json.providers.every(p => p.status.logged_in === false && String(p.status.error).includes('不支持')))
  assert.deepEqual((await api('/api/audio/elevenlabs/voices')).json, { available: false, voices: [] })

  const cron = await api('/api/cron/jobs', { method: 'POST', body: { name: '日报', prompt: '汇总', schedule: '0 9 * * *' } })
  assert.equal(cron.json.enabled, true)
  assert.equal(cron.json.schedule_display, '0 9 * * *')
  const paused = await api(`/api/cron/jobs/${cron.json.id}/pause`, { method: 'POST' })
  assert.equal(paused.json.enabled, false)
  assert.equal((await api(`/api/cron/jobs/${cron.json.id}`, { method: 'DELETE' })).json.ok, true)

  const profiles = await api('/api/profiles')
  assert.equal(profiles.json.profiles[0].name, 'default')
  assert.equal(profiles.json.profiles[0].is_default, true)

  const analytics = await api('/api/analytics/usage?days=30')
  assert.equal(analytics.json.period_days, 30)
  assert.ok(Array.isArray(analytics.json.daily))
  assert.equal(typeof analytics.json.totals.total_sessions, 'number')

  const logs = await api('/api/logs?file=gui&lines=5')
  assert.ok(Array.isArray(logs.json.lines))

  const unknown = await api('/api/nope')
  assert.equal(unknown.status, 404)
  const unauth = await fetch(`${info.baseUrl}/api/status`)
  assert.equal(unauth.status, 401)
})

test('config 持久化 notifications 与 mcp_servers（部分更新不互相覆盖，删除真删）', async () => {
  const put1 = await api('/api/config', { method: 'PUT', body: { config: { notifications: { enabled: false, sound: true } } } })
  assert.equal(put1.json.ok, true)
  let config = (await api('/api/config')).json
  assert.equal(config.notifications.enabled, false)
  assert.equal(config.notifications.sound, true)
  assert.equal(config.notifications.task_complete, true)

  await api('/api/config', { method: 'PUT', body: { config: { mcp_servers: { fs: { command: 'npx', args: [] }, web: { url: 'http://127.0.0.1:9' } } } } })
  config = (await api('/api/config')).json
  assert.deepEqual(Object.keys(config.mcp_servers).sort(), ['fs', 'web'])
  assert.equal(config.notifications.enabled, false)

  // 整段替换：删掉 web 后不能被 deepMerge 复活
  await api('/api/config', { method: 'PUT', body: { config: { mcp_servers: { fs: { command: 'npx', args: [] } } } } })
  config = (await api('/api/config')).json
  assert.deepEqual(Object.keys(config.mcp_servers), ['fs'])

  // 不带 mcp_servers 的部分更新保留现有服务器
  await api('/api/config', { method: 'PUT', body: { config: { notifications: { enabled: true, task_complete: true, error: true, sound: false } } } })
  config = (await api('/api/config')).json
  assert.deepEqual(Object.keys(config.mcp_servers), ['fs'])
  assert.equal(config.notifications.enabled, true)
})

test('WS 聊天全链路：create → prompt.submit → 流式事件 → 持久化 → 第二轮带历史', async () => {
  const client = await connectWs()
  try {
    await client.waitEvent(e => e.type === 'gateway.ready')
    const setup = await client.request('setup.runtime_check')
    assert.equal(setup.ok, true)

    const created = await client.request('session.create', { cols: 96 })
    assert.ok(created.session_id)
    assert.equal(created.stored_session_id, created.session_id)
    assert.equal(created.info.provider, 'reformed')

    const ack = await client.request('prompt.submit', { session_id: created.session_id, text: '你好吗' })
    assert.equal(ack.ok, true)
    const complete = await client.waitEvent(e => e.type === 'message.complete' && e.session_id === created.session_id)
    assert.equal(complete.payload.text, '你好，世界')
    assert.equal(complete.payload.usage.input, 11)
    assert.equal(complete.payload.usage.output, 7)
    const types = client.events.filter(e => e.session_id === created.session_id).map(e => e.type)
    assert.ok(types.includes('message.start'))
    assert.ok(types.includes('reasoning.delta'))
    assert.ok(types.filter(t => t === 'message.delta').length >= 2)
    const deltas = client.events
      .filter(e => e.type === 'message.delta' && e.session_id === created.session_id)
      .map(e => e.payload.text)
      .join('')
    assert.equal(deltas, '你好，世界')

    // 会话列表/消息/搜索/重命名
    const list = await api('/api/sessions?limit=40&offset=0&min_messages=0')
    const row = list.json.sessions.find(s => s.id === created.session_id)
    assert.ok(row)
    assert.equal(row.message_count, 2)
    assert.equal(row.input_tokens, 11)
    const messages = await api(`/api/sessions/${created.session_id}/messages`)
    assert.deepEqual(messages.json.messages.map(m => m.role), ['user', 'assistant'])
    assert.equal(messages.json.messages[1].content, '你好，世界')
    const search = await api(`/api/sessions/search?q=${encodeURIComponent('世界')}`)
    assert.equal(search.json.results[0].session_id, created.session_id)
    const renamed = await api(`/api/sessions/${created.session_id}`, { method: 'PATCH', body: { title: '问候' } })
    assert.equal(renamed.json.title, '问候')

    // 第二轮：历史随请求发出
    chatRequests.length = 0
    await client.request('prompt.submit', { session_id: created.session_id, text: '再来一句' })
    await client.waitEvent(
      e => e.type === 'message.complete' && e.session_id === created.session_id && chatRequests.length > 0,
      5000
    )
    // 等第二轮 complete（事件数组里已有第一轮，用消息数确认）
    await new Promise(r => setTimeout(r, 300))
    assert.equal(chatRequests.length, 1)
    assert.deepEqual(
      chatRequests[0].messages.map(m => m.role),
      ['system', 'user', 'assistant', 'user']
    )
    assert.equal(chatRequests[0].model, 'mock-model-a')

    // resume + usage + 删除
    const resumed = await client.request('session.resume', { session_id: created.session_id, cols: 96 })
    assert.equal(resumed.message_count, 4)
    const usage = await client.request('session.usage', { session_id: created.session_id })
    assert.equal(usage.calls, 2)
    assert.equal((await api(`/api/sessions/${created.session_id}`, { method: 'DELETE' })).json.ok, true)
    const afterDelete = await api('/api/sessions?limit=40')
    assert.ok(!afterDelete.json.sessions.some(s => s.id === created.session_id))
  } finally {
    client.ws.close()
  }
})

test('session.interrupt 中断慢流且不报 error', async () => {
  const client = await connectWs()
  try {
    const created = await client.request('session.create', {})
    await client.request('prompt.submit', { session_id: created.session_id, text: '慢慢来' })
    await client.waitEvent(e => e.type === 'message.delta' && e.session_id === created.session_id)
    await client.request('session.interrupt', { session_id: created.session_id })
    await client.waitEvent(
      e => e.type === 'session.info' && e.session_id === created.session_id && e.payload.running === false
    )
    assert.ok(!client.events.some(e => e.type === 'error' && e.session_id === created.session_id))
  } finally {
    client.ws.close()
  }
})

test('未配置网关：不崩，聊天给出中文错误事件', async () => {
  const saved = gatewayConfig
  gatewayConfig = { url: '', token: '' }
  try {
    const status = await api('/api/status')
    assert.equal(status.json.gateway_running, false)
    const client = await connectWs()
    try {
      const check = await client.request('setup.runtime_check')
      assert.equal(check.ok, false)
      assert.match(check.error, /尚未配置网关地址/)
      const created = await client.request('session.create', {})
      await client.request('prompt.submit', { session_id: created.session_id, text: '在吗' })
      const err = await client.waitEvent(e => e.type === 'error' && e.session_id === created.session_id)
      assert.match(err.payload.message, /尚未配置网关地址/)
    } finally {
      client.ws.close()
    }
  } finally {
    gatewayConfig = saved
  }
})

test('importSessions 导入旧会话且重复导入去重', async () => {
  const before = adapter._state.sessions.length
  const item = { id: 'legacy-1', title: '旧会话', messages: [{ role: 'user', content: '旧问题', timestamp: 1700000000 }, { role: 'assistant', content: [{ text: '旧回答' }] }, { role: 'bogus', content: 'x' }] }
  assert.deepEqual(adapter.importSessions([item]), { imported: 1, skipped: 0 })
  assert.deepEqual(adapter.importSessions([item]), { imported: 0, skipped: 1 })
  assert.equal(adapter._state.sessions.length, before + 1)
  const list = await api('/api/sessions?limit=50')
  assert.ok(list.json.sessions.some(s => s.id === 'legacy-1' && s.title === '旧会话' && s.message_count === 2))
})

test('消息平台目录：官方 20 个平台 id 与 Telegram 必填 Token 未设置', async () => {
  const res = await api('/api/messaging/platforms')
  assert.equal(res.status, 200)
  const platforms = res.json.platforms
  assert.equal(platforms.length, 20)
  const ids = platforms.map(p => p.id)
  for (const id of [
    'telegram', 'discord', 'slack', 'mattermost', 'matrix', 'signal', 'whatsapp',
    'bluebubbles', 'homeassistant', 'email', 'sms', 'dingtalk', 'feishu', 'wecom',
    'wecom_callback', 'weixin', 'qqbot', 'yuanbao', 'api_server', 'webhook'
  ]) {
    assert.ok(ids.includes(id), `目录应包含 ${id}`)
  }
  for (const platform of platforms) {
    assert.ok(platform.name && platform.description, `${platform.id} 应有中文名称与描述`)
    assert.match(platform.docs_url, /^https:\/\/hermes-agent\.nousresearch\.com\/docs\//)
    assert.equal(platform.error_message, null)
    assert.equal(platform.home_channel, null)
    for (const field of platform.env_vars) {
      for (const key of ['key', 'prompt', 'description', 'required', 'advanced', 'is_password', 'is_set', 'redacted_value', 'url']) {
        assert.ok(key in field, `${platform.id}.${field.key} 缺字段 ${key}`)
      }
    }
  }
  const telegram = platforms.find(p => p.id === 'telegram')
  assert.equal(telegram.name, 'Telegram')
  assert.equal(telegram.description, '通过 Telegram 机器人与 Hermes 对话。')
  const tokenField = telegram.env_vars.find(f => f.key === 'TELEGRAM_BOT_TOKEN')
  assert.ok(tokenField)
  assert.equal(tokenField.required, true)
  assert.equal(tokenField.is_password, true)
  assert.equal(tokenField.is_set, false)
  assert.equal(tokenField.redacted_value, null)
  assert.equal(telegram.configured, false)
  assert.equal(telegram.enabled, false)
  assert.equal(telegram.state, 'disabled')
  assert.equal(telegram.gateway_running, true)
  assert.equal(telegram.updated_at, null)
})

test('消息平台 PUT 保存凭证与开关：GET 脱敏、落盘无明文', async () => {
  const rawToken = '123456:SECRET-telegram-token-9876'
  const put = await api('/api/messaging/platforms/telegram', {
    method: 'PUT',
    body: {
      enabled: true,
      env: {
        TELEGRAM_BOT_TOKEN: `  ${rawToken}  `,
        TELEGRAM_ALLOWED_USERS: '111,222'
      }
    }
  })
  assert.equal(put.status, 200)
  assert.deepEqual(put.json, { ok: true, platform: 'telegram' })

  const res = await api('/api/messaging/platforms')
  const telegram = res.json.platforms.find(p => p.id === 'telegram')
  assert.equal(telegram.configured, true)
  assert.equal(telegram.enabled, true)
  assert.equal(telegram.state, 'pending_restart')
  assert.equal(typeof telegram.updated_at, 'string')
  const tokenField = telegram.env_vars.find(f => f.key === 'TELEGRAM_BOT_TOKEN')
  assert.equal(tokenField.is_set, true)
  assert.equal(tokenField.redacted_value, '••••9876')
  const usersField = telegram.env_vars.find(f => f.key === 'TELEGRAM_ALLOWED_USERS')
  assert.equal(usersField.is_set, true)
  assert.equal(usersField.redacted_value, '••••••••')
  assert.ok(!JSON.stringify(usersField).includes('111'), '短值不得回显末尾片段')
  const serialized = JSON.stringify(telegram)
  assert.ok(!serialized.includes(rawToken), 'GET 响应不得包含明文 Token')
  assert.ok(!serialized.includes('SECRET-telegram-token'), 'GET 响应不得包含明文凭证片段')

  // 落盘加密：state.json 不得出现明文 Token
  adapter.flushState()
  const disk = fs.readFileSync(path.join(dataDir, 'state.json'), 'utf8')
  assert.ok(!disk.includes(rawToken), 'state.json 不得包含明文 Token')
  assert.ok(!disk.includes('SECRET-telegram-token'), 'state.json 不得包含明文凭证片段')
  assert.match(disk, /aes-256-gcm-v1/)
})

test('消息平台 clear_env 只清该平台键并回到 not_configured', async () => {
  const clear = await api('/api/messaging/platforms/telegram', {
    method: 'PUT',
    body: { clear_env: ['TELEGRAM_BOT_TOKEN', 'TELEGRAM_ALLOWED_USERS'] }
  })
  assert.deepEqual(clear.json, { ok: true, platform: 'telegram' })
  const res = await api('/api/messaging/platforms')
  const telegram = res.json.platforms.find(p => p.id === 'telegram')
  assert.equal(telegram.configured, false)
  assert.equal(telegram.enabled, true)
  assert.equal(telegram.state, 'not_configured')
  const tokenField = telegram.env_vars.find(f => f.key === 'TELEGRAM_BOT_TOKEN')
  assert.equal(tokenField.is_set, false)
  assert.equal(tokenField.redacted_value, null)
  // 其他平台/无关 env 不受影响
  assert.equal((await api('/api/env')).json.FOO_KEY.is_set, true)
})

test('消息平台 PUT 拒绝外来 env 键、未知平台与非布尔 enabled', async () => {
  const foreign = await api('/api/messaging/platforms/telegram', {
    method: 'PUT',
    body: { env: { DISCORD_BOT_TOKEN: 'should-not-save' } }
  })
  assert.equal(foreign.json.ok, false)
  assert.match(foreign.json.error, /DISCORD_BOT_TOKEN/)
  assert.equal(adapter._state.env.DISCORD_BOT_TOKEN, undefined)

  const unknown = await api('/api/messaging/platforms/not-a-platform', {
    method: 'PUT',
    body: { enabled: true }
  })
  assert.equal(unknown.json.ok, false)
  assert.match(unknown.json.error, /未知消息平台/)

  const badEnabled = await api('/api/messaging/platforms/telegram', {
    method: 'PUT',
    body: { enabled: 'yes' }
  })
  assert.equal(badEnabled.json.ok, false)
  assert.match(badEnabled.json.error, /enabled/)

  const clearForeign = await api('/api/messaging/platforms/telegram', {
    method: 'PUT',
    body: { clear_env: ['SLACK_BOT_TOKEN'] }
  })
  assert.equal(clearForeign.json.ok, false)
  assert.match(clearForeign.json.error, /SLACK_BOT_TOKEN/)
})

test('消息平台 POST test：未配置返回 not_configured', async () => {
  const res = await api('/api/messaging/platforms/discord/test', { method: 'POST', body: {} })
  assert.equal(res.json.ok, false)
  assert.equal(res.json.state, 'not_configured')
  assert.match(res.json.message, /尚未配置/)
})

test('消息平台短值（<=8 字符）完全掩码，不泄露末尾片段', async () => {
  const put = await api('/api/messaging/platforms/webhook', {
    method: 'PUT',
    body: { env: { WEBHOOK_SECRET: '12345678' } }
  })
  assert.equal(put.json.ok, true)
  try {
    const res = await api('/api/messaging/platforms')
    const webhook = res.json.platforms.find(p => p.id === 'webhook')
    const field = webhook.env_vars.find(f => f.key === 'WEBHOOK_SECRET')
    assert.equal(field.is_set, true)
    assert.equal(field.redacted_value, '••••••••')
    assert.ok(!JSON.stringify(field).includes('5678'), '8 字符短值不得显示末 4 位')
  } finally {
    await api('/api/messaging/platforms/webhook', {
      method: 'PUT',
      body: { clear_env: ['WEBHOOK_SECRET'] }
    })
  }
})

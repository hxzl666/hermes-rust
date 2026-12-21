'use strict'
// v0.2.2 round3 复审修复：坏 JSON 400、OAuth poll 非 200、env 加密落盘+终端消费、
// 网关 local 模式真生效、reasoning_effort 校验。
const assert = require('node:assert/strict')
const fs = require('node:fs')
const http = require('node:http')
const os = require('node:os')
const path = require('node:path')
const { test, before, after } = require('node:test')
const { createReformedAdapter } = require('./reformed-adapter.cjs')

let mock, adapter, info, dataDir, gatewayConfig
const H = () => ({ 'X-Hermes-Session-Token': info.token, 'Content-Type': 'application/json' })

before(async () => {
  mock = http.createServer((req, res) => {
    const url = new URL(req.url, 'http://127.0.0.1')
    if (url.pathname === '/v1/models') {
      res.writeHead(200, { 'Content-Type': 'application/json' })
      res.end(JSON.stringify({ data: [{ id: 'deepseek-v4.1-flash' }] }))
      return
    }
    res.writeHead(404); res.end('{}')
  })
  await new Promise(r => mock.listen(0, '127.0.0.1', r))
  dataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'reformed-round3-'))
  gatewayConfig = { url: `http://127.0.0.1:${mock.address().port}`, token: 't', mode: 'remote' }
  adapter = createReformedAdapter({ dataDir, version: '0.2.2-test', getGatewayConfig: () => gatewayConfig })
  info = await adapter.start()
})
after(async () => { await adapter.stop(); await new Promise(r => mock.close(r)); fs.rmSync(dataDir, { recursive: true, force: true }) })

test('坏 JSON body 返回 400 且不建会话；非对象 body 同样 400', async () => {
  const beforeCount = adapter._state.sessions.length
  const bad = await fetch(`${info.baseUrl}/api/sessions`, { method: 'POST', headers: H(), body: '{坏json' })
  assert.equal(bad.status, 400)
  assert.equal((await bad.json()).ok, false)
  const nonObject = await fetch(`${info.baseUrl}/api/sessions`, { method: 'POST', headers: H(), body: '"x"' })
  assert.equal(nonObject.status, 400)
  assert.equal(adapter._state.sessions.length, beforeCount)
  const good = await fetch(`${info.baseUrl}/api/sessions`, { method: 'POST', headers: H(), body: '{}' })
  assert.equal(good.status, 200)
  assert.equal(adapter._state.sessions.length, beforeCount + 1)
})

test('OAuth poll/submit 失败非 200（501 不支持）', async () => {
  const poll = await fetch(`${info.baseUrl}/api/providers/oauth/nous/poll/sess-1`, { headers: H() })
  assert.equal(poll.status, 501)
  const pollJson = await poll.json()
  assert.equal(pollJson.ok, false)
  assert.equal(pollJson.status, 'error')
  const submit = await fetch(`${info.baseUrl}/api/providers/oauth/nous/submit`, {
    method: 'POST', headers: H(), body: JSON.stringify({ session_id: 's', code: 'c' })
  })
  assert.equal(submit.status, 501)
})

test('env 密钥加密落盘（state.json 无明文）、reveal/终端注入可用、重启读回', async () => {
  const put = await fetch(`${info.baseUrl}/api/env`, {
    method: 'PUT', headers: H(), body: JSON.stringify({ key: 'FOO_API_KEY', value: 'sk-round3-secret' })
  })
  assert.equal((await put.json()).ok, true)
  adapter.flushState()
  const raw = fs.readFileSync(path.join(dataDir, 'state.json'), 'utf8')
  assert.ok(!raw.includes('sk-round3-secret'), 'state.json 不得含明文密钥')
  assert.match(raw, /aes-256-gcm-v1/)
  const reveal = await (await fetch(`${info.baseUrl}/api/env/reveal`, {
    method: 'POST', headers: H(), body: JSON.stringify({ key: 'FOO_API_KEY' })
  })).json()
  assert.equal(reveal.value, 'sk-round3-secret')
  assert.equal(adapter.getEnvForTerminal().FOO_API_KEY, 'sk-round3-secret')
  const badKey = await fetch(`${info.baseUrl}/api/env`, {
    method: 'PUT', headers: H(), body: JSON.stringify({ key: '1BAD-KEY', value: 'x' })
  })
  assert.equal((await badKey.json()).ok, false)
  const a2 = createReformedAdapter({ dataDir, getGatewayConfig: () => gatewayConfig })
  const i2 = await a2.start()
  try {
    const env = await (await fetch(`${i2.baseUrl}/api/env`, { headers: { 'X-Hermes-Session-Token': i2.token } })).json()
    assert.equal(env.FOO_API_KEY.is_set, true)
    assert.equal(a2.getEnvForTerminal().FOO_API_KEY, 'sk-round3-secret')
  } finally { await a2.stop() }
})

test('旧版明文 env 读入后立即迁移为密文', async () => {
  const dir2 = fs.mkdtempSync(path.join(os.tmpdir(), 'reformed-round3-legacy-'))
  fs.writeFileSync(path.join(dir2, 'state.json'), JSON.stringify({
    model: '', config: {}, env: { LEGACY_KEY: 'legacy-plain-secret' },
    sessions: [], cronJobs: [], profiles: []
  }))
  const a2 = createReformedAdapter({ dataDir: dir2, getGatewayConfig: () => gatewayConfig })
  try {
    const raw = fs.readFileSync(path.join(dir2, 'state.json'), 'utf8')
    assert.ok(!raw.includes('legacy-plain-secret'), '迁移后不得残留明文')
    assert.equal(a2.getEnvForTerminal().LEGACY_KEY, 'legacy-plain-secret')
  } finally { await a2.stop(); fs.rmSync(dir2, { recursive: true, force: true }) }
})

test('网关 mode=local 真生效：不走网关，setup 报告未配置', async () => {
  gatewayConfig = { url: `http://127.0.0.1:${mock.address().port}`, token: 't', mode: 'local' }
  try {
    assert.equal(adapter.gateway().v1, '')
    assert.deepEqual(await adapter.handleRpc('setup.status', {}), { provider_configured: false })
    const probe = await adapter.probeGateway()
    assert.equal(probe.ok, false)
    assert.match(probe.error, /尚未配置网关/)
  } finally {
    gatewayConfig = { url: `http://127.0.0.1:${mock.address().port}`, token: 't', mode: 'remote' }
  }
  assert.deepEqual(await adapter.handleRpc('setup.status', {}), { provider_configured: true })
})

test('reasoning_effort schema 为 select 且非法值不存', async () => {
  const schema = await (await fetch(`${info.baseUrl}/api/config/schema`, { headers: H() })).json()
  assert.equal(schema.fields['agent.reasoning_effort'].type, 'select')
  assert.deepEqual(schema.fields['agent.reasoning_effort'].options, ['', 'none', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max', 'ultra-max'])
  await fetch(`${info.baseUrl}/api/config`, {
    method: 'PUT', headers: H(), body: JSON.stringify({ config: { agent: { reasoning_effort: 'HIGH' } } })
  })
  let cfg = await (await fetch(`${info.baseUrl}/api/config`, { headers: H() })).json()
  assert.equal(cfg.agent.reasoning_effort, 'high')
  await fetch(`${info.baseUrl}/api/config`, {
    method: 'PUT', headers: H(), body: JSON.stringify({ config: { agent: { reasoning_effort: 'turbo' } } })
  })
  cfg = await (await fetch(`${info.baseUrl}/api/config`, { headers: H() })).json()
  assert.equal(cfg.agent.reasoning_effort, '')
})

'use strict'
// v0.2.1: 模型链默认顺序、524 切 fallback、流式默认开、缓存命中统计。
const assert = require('node:assert/strict')
const fs = require('node:fs'); const http = require('node:http')
const os = require('node:os'); const path = require('node:path')
const { test, before, after } = require('node:test')
const { createReformedAdapter } = require('./reformed-adapter.cjs')
let mock, adapter, info, dataDir
const reqs = []
before(async () => {
  mock = http.createServer((req, res) => {
    const url = new URL(req.url, 'http://127.0.0.1')
    if (url.pathname === '/v1/models') {
      res.writeHead(200, { 'Content-Type': 'application/json' })
      // 故意乱序，适配层应按模型链排
      res.end(JSON.stringify({ data: [{ id: 'muse-spark-1.3-contributor' }, { id: 'other' }, { id: 'deepseek-v4.1-flash' }, { id: 'muse-ember-1.1' }, { id: 'muse-spark-1.2-contributor' }] }))
      return
    }
    if (url.pathname === '/v1/chat/completions') {
      const chunks = []; req.on('data', c => chunks.push(c)); req.on('end', () => {
        const body = JSON.parse(Buffer.concat(chunks).toString('utf8')); reqs.push(body)
        assert.equal(body.stream, true)
        const last = [...body.messages].reverse().find(m => m.role === 'user')?.content || ''
        if (body.model === 'deepseek-v4.1-flash' && last.includes('blank')) { res.writeHead(200, { 'Content-Type': 'text/event-stream' }); res.end('data: {"choices":[{"delta":{"content":"  \\n"}}]}\n\ndata: [DONE]\n\n'); return }
        if (body.model === 'deepseek-v4.1-flash' && last.includes('sseerr')) { res.writeHead(200, { 'Content-Type': 'text/event-stream' }); res.end('data: {"error":{"message":"boom","code":524}}\n\ndata: [DONE]\n\n'); return }
        if (body.model === 'deepseek-v4.1-flash' && last.includes('headstall')) { return }
        if (body.model === 'deepseek-v4.1-flash' && last.includes('stall')) { res.writeHead(200, { 'Content-Type': 'text/event-stream' }); return }
        if (body.model === 'deepseek-v4.1-flash') { res.writeHead(last.includes('520') ? 520 : 524, { 'Content-Type': 'application/json' }); res.end('{"error":"timeout"}'); return }
        res.writeHead(200, { 'Content-Type': 'text/event-stream' })
        res.write(`data: ${JSON.stringify({ choices: [{ delta: { content: '好' } }] })}\n\n`)
        res.write(`data: ${JSON.stringify({ choices: [{ delta: {}, finish_reason: 'stop' }], usage: { prompt_tokens: 100, completion_tokens: 5, prompt_tokens_details: { cached_tokens: 99 } } })}\n\n`)
        res.end('data: [DONE]\n\n')
      }); return
    }
    res.writeHead(404); res.end('{}')
  })
  await new Promise(r => mock.listen(0, '127.0.0.1', r))
  dataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'reformed-v021-'))
  adapter = createReformedAdapter({ dataDir, version: '0.2.1-test', getGatewayConfig: () => ({ url: `http://127.0.0.1:${mock.address().port}`, token: 't' }) })
  info = await adapter.start()
})
after(async () => { await adapter.stop(); await new Promise(r => mock.close(r)); fs.rmSync(dataDir, { recursive: true, force: true }) })

test('模型链顺序 + 524 切 ember + 缓存命中 99%', async () => {
  const opt = await (await fetch(`${info.baseUrl}/api/model/options`, { headers: { 'X-Hermes-Session-Token': info.token } })).json()
  assert.deepEqual(opt.providers[0].models.slice(0, 4), ['deepseek-v4.1-flash', 'muse-ember-1.1', 'muse-spark-1.2-contributor', 'muse-spark-1.3-contributor'])
  assert.equal(opt.model, 'deepseek-v4.1-flash')
  const ws = new WebSocket(info.wsUrl); const events = []; const pending = new Map(); let id = 0
  ws.addEventListener('message', ev => { const f = JSON.parse(String(ev.data))
    if (f.id != null) { pending.get(f.id)?.(f.result); pending.delete(f.id) } else if (f.method === 'event') events.push(f.params) })
  await new Promise(r => ws.addEventListener('open', r))
  const rpc = (method, params = {}) => new Promise(res => { const i = ++id; pending.set(i, res); ws.send(JSON.stringify({ jsonrpc: '2.0', id: i, method, params })) })
  const created = await rpc('session.create', {})
  await rpc('prompt.submit', { session_id: created.session_id, text: 'hi' })
  const t0 = Date.now()
  while (!events.some(e => e.type === 'message.complete') && Date.now() - t0 < 8000) await new Promise(r => setTimeout(r, 50))
  const complete = events.find(e => e.type === 'message.complete')
  assert.ok(complete, '应完成'); assert.equal(complete.payload.text, '好')
  assert.deepEqual(reqs.map(r => r.model), ['deepseek-v4.1-flash', 'muse-ember-1.1'])
  assert.equal(reqs[0].messages[0].role, 'system')
  assert.match(reqs[0].messages[0].content, /说明.*代码.*总结/s)
  assert.equal(complete.payload.usage.cached_tokens, 99)
  assert.equal(complete.payload.usage.cache_hit_rate_percent, 99)
  assert.equal(complete.payload.usage.aggregate_cache_hit_rate_percent, 99)
  const usage = await rpc('session.usage', { session_id: created.session_id })
  assert.equal(usage.cached_tokens, 99)
  ws.close()
})

test('520 与停滞都切 fallback，/cache 可见', async () => {
  process.env.HERMES_STREAM_STALL_SECS = '0.3'
  const ws = new WebSocket(info.wsUrl); const events = []; const pending = new Map(); let id = 100
  ws.addEventListener('message', ev => { const f = JSON.parse(String(ev.data))
    if (f.id != null) { pending.get(f.id)?.(f.result); pending.delete(f.id) } else if (f.method === 'event') events.push(f.params) })
  await new Promise(r => ws.addEventListener('open', r))
  const rpc = (method, params = {}) => new Promise(res => { const i = ++id; pending.set(i, res); ws.send(JSON.stringify({ jsonrpc: '2.0', id: i, method, params })) })
  for (const text of ['520 please', 'stall please', 'sseerr please', 'headstall please', 'blank please']) {
    const before = reqs.length
    const created = await rpc('session.create', {})
    await rpc('prompt.submit', { session_id: created.session_id, text })
    const t0 = Date.now()
    while (!events.some(e => e.type === 'message.complete' && e.session_id === created.session_id) && Date.now() - t0 < 8000) await new Promise(r => setTimeout(r, 50))
    assert.ok(events.some(e => e.type === 'message.complete' && e.session_id === created.session_id), text)
    assert.deepEqual(reqs.slice(before).map(r => r.model), ['deepseek-v4.1-flash', 'muse-ember-1.1'], text)
    const out = await rpc('slash.exec', { session_id: created.session_id, command: '/cache' })
    assert.match(JSON.stringify(out), /缓存命中/)
  }
  delete process.env.HERMES_STREAM_STALL_SECS
  ws.close()
})

test('禁用模型不可选', async () => {
  const r = await fetch(`${info.baseUrl}/api/model/set`, { method: 'POST', headers: { 'Content-Type': 'application/json', 'X-Hermes-Session-Token': info.token }, body: JSON.stringify({ model: ' GLM-5.3 ' }) })
  const j = await r.json(); assert.equal(j.ok, false)
  const opt = await (await fetch(`${info.baseUrl}/api/model/options`, { headers: { 'X-Hermes-Session-Token': info.token } })).json()
  assert.ok(!opt.providers[0].models.includes('glm-5.3'))
})

test('损坏持久化状态不崩', async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'reformed-null-'))
  fs.writeFileSync(path.join(dir, 'state.json'), JSON.stringify({
    model: ' GLM-5.3 ', sessions: [null, { id: 's1', messages: null, last_active: 'x', usage: { input: '9' } }, { id: 's2', messages: [null] }],
    profiles: [null, { name: null }, { name: 'ok', model: 'big-pickle' }], cronJobs: [null],
    cacheStats: { input: 0, cached: 50, requests: 1, attempts: 2 }, config: { terminal: { cwd: {} }, agent: { reasoning_effort: 42 } }
  }))
  const a2 = createReformedAdapter({ dataDir: dir, getGatewayConfig: () => ({ url: '', token: '' }) })
  const i2 = await a2.start()
  try {
    const cfg = await (await fetch(`${i2.baseUrl}/api/config`, { headers: { 'X-Hermes-Session-Token': i2.token } })).json()
    assert.equal(typeof cfg.terminal.cwd, 'string'); assert.equal(typeof cfg.agent.reasoning_effort, 'string')
    for (const pathName of ['/api/sessions', '/api/profiles', '/api/analytics/usage?days=30', '/api/config']) {
      const r = await fetch(`${i2.baseUrl}${pathName}`, { headers: { 'X-Hermes-Session-Token': i2.token } })
      assert.equal(r.status, 200, pathName)
    }
  } finally { await a2.stop(); fs.rmSync(dir, { recursive: true, force: true }) }
})

test('假成功与原型键防护', async () => {
  const h = { 'Content-Type': 'application/json', 'X-Hermes-Session-Token': info.token }
  const del = await (await fetch(`${info.baseUrl}/api/cron/jobs/nope`, { method: 'DELETE', headers: h })).json()
  assert.equal(del.ok, false)
  const bad = await (await fetch(`${info.baseUrl}/api/cron/jobs`, { method: 'POST', headers: h, body: JSON.stringify('garbage') })).json()
  assert.equal(bad.ok, false)
  assert.equal({}.input, undefined)
})

test('失败非200+cron无名+auxiliary不改主模型', async () => {
  const H = { 'X-Hermes-Session-Token': info.token, 'Content-Type': 'application/json' }
  const r1 = await fetch(`${info.baseUrl}/api/cron/jobs/nope/trigger`, { method: 'POST', headers: H })
  assert.ok(r1.status >= 400)
  const r2 = await fetch(`${info.baseUrl}/api/cron/jobs`, { method: 'POST', headers: H, body: JSON.stringify({ prompt: 'hi', schedule: '* * * * *' }) })
  assert.equal(r2.status, 200)
  await fetch(`${info.baseUrl}/api/model/set`, { method: 'POST', headers: H, body: JSON.stringify({ model: 'muse-ember-1.1', scope: 'auxiliary', task: 'vision' }) })
  const m = await (await fetch(`${info.baseUrl}/api/model/info`, { headers: H })).json()
  assert.equal(m.model, 'deepseek-v4.1-flash')
})

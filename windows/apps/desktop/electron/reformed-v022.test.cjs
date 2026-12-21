'use strict'
// v0.2.2 复审修复：inert 配置接真消费方/摘除、auxiliaryModels 持久化、图片模式。
const assert = require('node:assert/strict')
const fs = require('node:fs'); const http = require('node:http')
const os = require('node:os'); const path = require('node:path')
const { test, before, after } = require('node:test')
const { createReformedAdapter } = require('./reformed-adapter.cjs')
let mock, adapter, info, dataDir
const reqs = []
let rejectImages = false
let failTitle = false
const H = () => ({ 'X-Hermes-Session-Token': info.token, 'Content-Type': 'application/json' })
async function putConfig(config) {
  const r = await fetch(`${info.baseUrl}/api/config`, { method: 'PUT', headers: H(), body: JSON.stringify({ config }) })
  assert.equal((await r.json()).ok, true)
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
    await new Promise(r => setTimeout(r, 30))
  }
}
before(async () => {
  mock = http.createServer((req, res) => {
    const url = new URL(req.url, 'http://127.0.0.1')
    if (url.pathname === '/v1/models') {
      res.writeHead(200, { 'Content-Type': 'application/json' })
      res.end(JSON.stringify({ data: [{ id: 'deepseek-v4.1-flash' }, { id: 'muse-ember-1.1' }] }))
      return
    }
    if (url.pathname === '/v1/chat/completions') {
      const chunks = []; req.on('data', c => chunks.push(c)); req.on('end', () => {
        const body = JSON.parse(Buffer.concat(chunks).toString('utf8')); reqs.push(body)
        if (rejectImages && JSON.stringify(body.messages).includes('image_url')) {
          res.writeHead(400, { 'Content-Type': 'application/json' }); res.end('{"error":"no vision"}'); return
        }
        if (body.stream === false) { // title_generation 非流式请求
          if (failTitle) { res.writeHead(500, { 'Content-Type': 'application/json' }); res.end('{"error":"title down"}'); return }
          res.writeHead(200, { 'Content-Type': 'application/json' })
          res.end(JSON.stringify({ choices: [{ message: { content: '《生成标题甲》' } }], usage: { prompt_tokens: 5, completion_tokens: 3 } }))
          return
        }
        res.writeHead(200, { 'Content-Type': 'text/event-stream' })
        res.write(`data: ${JSON.stringify({ choices: [{ delta: { reasoning_content: '想一想', content: '好' } }] })}\n\n`)
        res.write(`data: ${JSON.stringify({ choices: [{ delta: {}, finish_reason: 'stop' }], usage: { prompt_tokens: 10, completion_tokens: 2 } })}\n\n`)
        res.end('data: [DONE]\n\n')
      }); return
    }
    res.writeHead(404); res.end('{}')
  })
  await new Promise(r => mock.listen(0, '127.0.0.1', r))
  dataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'reformed-v022-'))
  adapter = createReformedAdapter({ dataDir, version: '0.2.2-test', getGatewayConfig: () => ({ url: `http://127.0.0.1:${mock.address().port}`, token: 't' }) })
  info = await adapter.start()
})
after(async () => { await adapter.stop(); await new Promise(r => mock.close(r)); fs.rmSync(dataDir, { recursive: true, force: true }) })

test('摘除字段不在 schema/config，image_input_mode 能存', async () => {
  const schema = await (await fetch(`${info.baseUrl}/api/config/schema`, { headers: H() })).json()
  assert.equal(schema.fields['voice.auto_tts'], undefined)
  assert.equal(schema.fields['stt.provider'], undefined)
  await putConfig({ agent: { image_input_mode: 'text' }, voice: { auto_tts: true }, stt: { provider: 'x' }, timezone: 'Not/AZone' })
  const cfg = await (await fetch(`${info.baseUrl}/api/config`, { headers: H() })).json()
  assert.equal(cfg.agent.image_input_mode, 'text')
  assert.equal(cfg.voice.auto_tts, undefined)
  assert.equal(cfg.stt.provider, undefined)
  assert.equal(cfg.timezone, '') // 非法时区不存假值
})

test('max_turns/service_tier 进请求，timezone+soul+recall 进系统提示，开关可关', async () => {
  await fetch(`${info.baseUrl}/api/profiles/default/soul`, { method: 'PUT', headers: H(), body: JSON.stringify({ content: 'SOUL标记' }) })
  await chat('旧会话主题甲')
  await putConfig({ timezone: 'Asia/Shanghai', agent: { max_turns: 7, service_tier: 'priority', image_input_mode: 'auto' }, memory: { memory_enabled: true, user_profile_enabled: true } })
  reqs.length = 0
  await chat('你好')
  assert.equal(reqs[0].max_turns, 7)
  assert.equal(reqs[0].service_tier, 'priority')
  const sys = reqs[0].messages[0].content
  assert.match(sys, /当前时间（时区 Asia\/Shanghai）/)
  assert.match(sys, /SOUL标记/)
  assert.match(sys, /跨会话记忆/)
  assert.match(sys, /旧会话主题甲/)
  await putConfig({ memory: { memory_enabled: false, user_profile_enabled: false } })
  reqs.length = 0
  await chat('再来')
  assert.doesNotMatch(reqs[0].messages[0].content, /SOUL标记|跨会话记忆/)
  await putConfig({ memory: { memory_enabled: true, user_profile_enabled: true } })
})

test('show_reasoning 关：不保存推理，messages 接口也不带', async () => {
  await putConfig({ display: { show_reasoning: false } })
  const sid = await chat('推理测试')
  const s = adapter._state.sessions.find(x => x.id === sid)
  assert.equal(s.messages.at(-1).reasoning_content, null)
  const msgs = await (await fetch(`${info.baseUrl}/api/sessions/${sid}/messages`, { headers: H() })).json()
  assert.ok(msgs.messages.every(m => !m.reasoning_content))
  await putConfig({ display: { show_reasoning: true } })
  const sid2 = await chat('推理测试2')
  assert.equal(adapter._state.sessions.find(x => x.id === sid2).messages.at(-1).reasoning_content, '想一想')
})

test('model_context_length 截断最早历史', async () => {
  const created = await adapter.handleRpc('session.create', {})
  const sid = created.session_id
  await chat('第一轮' + '甲'.repeat(400), sid)
  await chat('第二轮' + '乙'.repeat(400), sid)
  await putConfig({ model_context_length: 300 })
  reqs.length = 0
  await chat('第三轮', sid)
  const sent = JSON.stringify(reqs[0].messages)
  assert.ok(!sent.includes('甲'.repeat(50)), '最早历史应被丢弃')
  assert.ok(sent.includes('第三轮'))
  await putConfig({ model_context_length: 0 })
})

test('图片模式 text/native/auto 拒绝改文本', async () => {
  const img = path.join(dataDir, 'pic.png')
  fs.writeFileSync(img, Buffer.from([0x89, 0x50, 0x4e, 0x47, 1, 2, 3]))
  // text：只发文件名
  await putConfig({ agent: { image_input_mode: 'text' } })
  let created = await adapter.handleRpc('session.create', {})
  let r = await adapter.handleRpc('image.attach', { session_id: created.session_id, path: img })
  assert.equal(r.attached, true)
  reqs.length = 0
  await chat('看图', created.session_id)
  assert.ok(!JSON.stringify(reqs[0].messages).includes('image_url'))
  assert.match(JSON.stringify(reqs[0].messages), /图片附件：pic\.png/)
  // native：原图 image_url
  await putConfig({ agent: { image_input_mode: 'native' } })
  created = await adapter.handleRpc('session.create', {})
  await adapter.handleRpc('image.attach', { session_id: created.session_id, path: img })
  reqs.length = 0
  await chat('看图', created.session_id)
  assert.match(JSON.stringify(reqs[0].messages), /data:image\/png;base64,/)
  // auto：网关 400 拒绝原图后改文本重试成功
  await putConfig({ agent: { image_input_mode: 'auto' } })
  rejectImages = true
  created = await adapter.handleRpc('session.create', {})
  await adapter.handleRpc('image.attach', { session_id: created.session_id, path: img })
  reqs.length = 0
  await chat('看图', created.session_id)
  rejectImages = false
  assert.equal(reqs.length, 2)
  assert.ok(JSON.stringify(reqs[0].messages).includes('image_url'))
  assert.ok(!JSON.stringify(reqs[1].messages).includes('image_url'))
})

test('auxiliaryModels 重启后读回', async () => {
  await fetch(`${info.baseUrl}/api/model/set`, { method: 'POST', headers: H(), body: JSON.stringify({ model: 'muse-ember-1.1', scope: 'auxiliary', task: 'vision' }) })
  adapter.flushState()
  const a2 = createReformedAdapter({ dataDir, getGatewayConfig: () => ({ url: `http://127.0.0.1:${mock.address().port}`, token: 't' }) })
  const i2 = await a2.start()
  try {
    const aux = await (await fetch(`${i2.baseUrl}/api/model/auxiliary`, { headers: { 'X-Hermes-Session-Token': i2.token } })).json()
    assert.deepEqual(aux.tasks, [{ task: 'vision', model: 'muse-ember-1.1', provider: 'reformed' }])
  } finally { await a2.stop() }
})

// ---- round2 复审 ----
async function setModel(body) {
  const r = await fetch(`${info.baseUrl}/api/model/set`, { method: 'POST', headers: H(), body: JSON.stringify(body) })
  return { status: r.status, json: await r.json() }
}
async function getAux() {
  return (await fetch(`${info.baseUrl}/api/model/auxiliary`, { headers: H() })).json()
}

test('round2: terminal.backend/timeout/persistent_shell 摘除，personality 进系统提示', async () => {
  const schema = await (await fetch(`${info.baseUrl}/api/config/schema`, { headers: H() })).json()
  assert.equal(schema.fields['terminal.backend'], undefined)
  assert.equal(schema.fields['terminal.timeout'], undefined)
  assert.equal(schema.fields['terminal.persistent_shell'], undefined)
  await putConfig({ terminal: { cwd: '/tmp/x', backend: 'docker', timeout: 5, persistent_shell: true }, display: { personality: 'concise' } })
  const cfg = await (await fetch(`${info.baseUrl}/api/config`, { headers: H() })).json()
  assert.deepEqual(cfg.terminal, { cwd: '/tmp/x' })
  reqs.length = 0
  await chat('个性测试')
  assert.match(reqs[0].messages[0].content, /助手风格（personality=concise）：简洁/)
  await putConfig({ display: { personality: 'none' } })
  reqs.length = 0
  await chat('无个性测试')
  assert.doesNotMatch(reqs[0].messages[0].content, /助手风格/)
})

test('round2: 不支持的辅助任务拒存，__reset__ 真清空', async () => {
  assert.equal((await setModel({ model: 'muse-ember-1.1', scope: 'auxiliary', task: 'vision' })).json.ok, true)
  const bad = await setModel({ model: 'muse-ember-1.1', scope: 'auxiliary', task: 'compression' })
  assert.equal(bad.json.ok, false)
  assert.match(bad.json.error, /不支持辅助任务/)
  assert.deepEqual((await getAux()).tasks.map(t => t.task), ['vision'])
  const reset = await setModel({ model: 'deepseek-v4.1-flash', scope: 'auxiliary', task: '__reset__' })
  assert.equal(reset.json.ok, true)
  assert.deepEqual((await getAux()).tasks, [])
  assert.deepEqual(adapter._state.auxiliaryModels, {})
})

test('round2: vision 辅助模型带图轮次真消费且不顶替主模型', async () => {
  await setModel({ model: 'deepseek-v4.1-flash', scope: 'main' })
  await setModel({ model: 'muse-ember-1.1', scope: 'auxiliary', task: 'vision' })
  await putConfig({ agent: { image_input_mode: 'native' } })
  const img = path.join(dataDir, 'pic2.png')
  fs.writeFileSync(img, Buffer.from([0x89, 0x50, 0x4e, 0x47, 1, 2, 3]))
  const created = await adapter.handleRpc('session.create', {})
  await adapter.handleRpc('image.attach', { session_id: created.session_id, path: img })
  reqs.length = 0
  await chat('看图说话', created.session_id)
  assert.equal(reqs[0].model, 'muse-ember-1.1')
  const s = adapter._state.sessions.find(x => x.id === created.session_id)
  assert.equal(s.model, 'deepseek-v4.1-flash') // 会话主模型未被 vision 顶替
  reqs.length = 0
  await chat('纯文本追问', created.session_id)
  assert.equal(reqs[0].model, 'deepseek-v4.1-flash')
  await setModel({ model: 'deepseek-v4.1-flash', scope: 'auxiliary', task: '__reset__' })
})

test('round2: title_generation 辅助模型真生成标题，失败回退截断', async () => {
  await setModel({ model: 'muse-ember-1.1', scope: 'auxiliary', task: 'title_generation' })
  reqs.length = 0
  const sid = await chat('标题测试问题内容')
  const s = adapter._state.sessions.find(x => x.id === sid)
  assert.equal(s.title, '生成标题甲')
  const titleReq = reqs.find(r => r.stream === false)
  assert.equal(titleReq.model, 'muse-ember-1.1')
  assert.ok(s.usage_by_model['muse-ember-1.1'].calls >= 1)
  failTitle = true
  const sid2 = await chat('回退标题问题')
  failTitle = false
  assert.equal(adapter._state.sessions.find(x => x.id === sid2).title, '回退标题问题')
  await setModel({ model: 'deepseek-v4.1-flash', scope: 'auxiliary', task: '__reset__' })
  assert.deepEqual((await getAux()).tasks, [])
})

test('round2: 旧状态残留 terminal 字段与不支持的辅助任务读入时清理', async () => {
  const dir2 = fs.mkdtempSync(path.join(os.tmpdir(), 'reformed-v022-legacy-'))
  fs.writeFileSync(path.join(dir2, 'state.json'), JSON.stringify({
    model: 'deepseek-v4.1-flash',
    config: { terminal: { cwd: '/tmp/y', backend: 'docker', timeout: 9, persistent_shell: true } },
    auxiliaryModels: { vision: 'muse-ember-1.1', compression: 'muse-ember-1.1', __reset__: 'deepseek-v4.1-flash' },
    sessions: [], cronJobs: [], profiles: []
  }))
  const a2 = createReformedAdapter({ dataDir: dir2, getGatewayConfig: () => ({ url: `http://127.0.0.1:${mock.address().port}`, token: 't' }) })
  const i2 = await a2.start()
  try {
    const h = { 'X-Hermes-Session-Token': i2.token }
    const cfg = await (await fetch(`${i2.baseUrl}/api/config`, { headers: h })).json()
    assert.deepEqual(cfg.terminal, { cwd: '/tmp/y' })
    const aux = await (await fetch(`${i2.baseUrl}/api/model/auxiliary`, { headers: h })).json()
    assert.deepEqual(aux.tasks, [{ task: 'vision', model: 'muse-ember-1.1', provider: 'reformed' }])
  } finally { await a2.stop(); fs.rmSync(dir2, { recursive: true, force: true }) }
})

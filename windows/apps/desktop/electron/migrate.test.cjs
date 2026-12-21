const assert = require('node:assert/strict')
const crypto = require('node:crypto')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const test = require('node:test')

const { candidateHermesHomes, detectHermesHomes, migrateHermesData, readStateDbSessions } = require('./migrate.cjs')

const FAKE_SECRET = 'FAKE-SECRET-VALUE-DO-NOT-LOG'

function writeFile(root, relative, contents) {
  const target = path.join(root, relative)
  fs.mkdirSync(path.dirname(target), { recursive: true })
  fs.writeFileSync(target, contents)
  return target
}

// Recursive { relativePath: sha256 } snapshot, to prove the source tree is
// byte-for-byte untouched by an import.
function snapshot(root) {
  const out = {}
  const walk = dir => {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name))) {
      const full = path.join(dir, entry.name)
      const relative = path.relative(root, full)
      if (entry.isDirectory()) walk(full)
      else if (entry.isFile()) out[relative] = crypto.createHash('sha256').update(fs.readFileSync(full)).digest('hex')
      else out[relative] = '<non-file>'
    }
  }
  walk(root)
  return out
}

function makeSourceHome(root) {
  const source = path.join(root, 'profile', '.hermes')
  writeFile(source, 'sessions/one.json', '{"id":"one"}')
  writeFile(source, 'sessions/nested/two.json', '{"id":"two"}')
  writeFile(source, 'memory/MEMORY.md', 'remember this')
  writeFile(source, 'memory/notes/todo.md', 'todo')
  writeFile(source, 'skills/demo/SKILL.md', '# demo skill')
  writeFile(source, 'skills/demo/run.py', 'print("hi")')
  writeFile(source, 'config.yaml', 'model: test\n')
  writeFile(source, '.env', `EXAMPLE_API_KEY=${FAKE_SECRET}\n`)
  writeFile(source, 'state.db', 'fake-sqlite-bytes')
  writeFile(source, 'state.db-wal', 'fake-wal-bytes')
  // Not part of the import set: must stay behind.
  writeFile(source, 'hermes-agent/should-not-copy.txt', 'nope')
  return source
}

test('candidateHermesHomes orders HERMES_HOME, LOCALAPPDATA, APPDATA, USERPROFILE and dedupes', () => {
  const env = {
    HERMES_HOME: '/tmp/hermes-home',
    LOCALAPPDATA: '/tmp/local',
    APPDATA: '/tmp/roaming',
    USERPROFILE: '/tmp/profile'
  }
  assert.deepEqual(candidateHermesHomes(env), [
    { kind: 'HERMES_HOME', path: '/tmp/hermes-home' },
    { kind: 'LOCALAPPDATA', path: '/tmp/local/hermes' },
    { kind: 'APPDATA', path: '/tmp/roaming/hermes' },
    { kind: 'USERPROFILE', path: '/tmp/profile/.hermes' }
  ])

  const dupes = candidateHermesHomes({ HERMES_HOME: '/tmp/local/hermes', LOCALAPPDATA: '/tmp/local' })
  assert.deepEqual(dupes, [{ kind: 'HERMES_HOME', path: '/tmp/local/hermes' }])

  assert.deepEqual(candidateHermesHomes({}), [])
})

test('migrateHermesData copies, counts, backs up existing data and leaves the source untouched', async t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'hermes-migrate-'))
  t.after(() => fs.rmSync(root, { recursive: true, force: true }))

  const source = makeSourceHome(root)
  const userDataDir = path.join(root, 'userData')
  const destDir = path.join(userDataDir, 'hermes-data')
  // Pre-existing destination data that differs from the source: it must be
  // backed up before being overwritten, not silently lost.
  writeFile(destDir, 'config.yaml', 'model: old\n')
  writeFile(destDir, 'sessions/keep.json', '{"id":"keep"}')

  const before = snapshot(source)
  const logs = []
  const result = await migrateHermesData({
    env: { USERPROFILE: path.join(root, 'profile') },
    userDataDir,
    now: new Date(2026, 11, 20, 11, 52, 45),
    logger: line => logs.push(line)
  })

  assert.deepEqual(
    {
      sessions: result.sessions,
      db: result.db,
      memory: result.memory,
      config: result.config,
      skills: result.skills,
      skipped: result.skipped
    },
    { sessions: 2, db: 1, memory: 2, config: 2, skills: 2, skipped: 0 }
  )
  assert.equal(result.sourceDir, source)
  assert.equal(result.destDir, destDir)

  // Copied contents, including the .env and the db WAL sidecar.
  assert.equal(fs.readFileSync(path.join(destDir, 'sessions/nested/two.json'), 'utf8'), '{"id":"two"}')
  assert.equal(fs.readFileSync(path.join(destDir, 'memory/MEMORY.md'), 'utf8'), 'remember this')
  assert.equal(fs.readFileSync(path.join(destDir, 'skills/demo/SKILL.md'), 'utf8'), '# demo skill')
  assert.equal(fs.readFileSync(path.join(destDir, 'config.yaml'), 'utf8'), 'model: test\n')
  assert.equal(fs.readFileSync(path.join(destDir, '.env'), 'utf8'), `EXAMPLE_API_KEY=${FAKE_SECRET}\n`)
  assert.equal(fs.readFileSync(path.join(destDir, 'state.db'), 'utf8'), 'fake-sqlite-bytes')
  assert.equal(fs.readFileSync(path.join(destDir, 'state.db-wal'), 'utf8'), 'fake-wal-bytes')
  // Pre-existing extra file survives; non-imported source files stay behind.
  assert.equal(fs.readFileSync(path.join(destDir, 'sessions/keep.json'), 'utf8'), '{"id":"keep"}')
  assert.equal(fs.existsSync(path.join(destDir, 'hermes-agent')), false)

  // Backup holds the overwritten pre-existing data.
  assert.equal(result.backupDir, `${destDir}.backup-20261220-115245`)
  assert.equal(fs.readFileSync(path.join(result.backupDir, 'config.yaml'), 'utf8'), 'model: old\n')
  assert.equal(fs.readFileSync(path.join(result.backupDir, 'sessions/keep.json'), 'utf8'), '{"id":"keep"}')

  // Copy-only: source tree identical afterwards.
  assert.deepEqual(snapshot(source), before)

  // Secret values never reach logs or the return value.
  assert.equal(logs.join('\n').includes(FAKE_SECRET), false)
  assert.equal(JSON.stringify(result).includes(FAKE_SECRET), false)
})

test('re-running the import dedupes identical files and needs no new backup', async t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'hermes-migrate-'))
  t.after(() => fs.rmSync(root, { recursive: true, force: true }))

  const source = makeSourceHome(root)
  const userDataDir = path.join(root, 'userData')
  const env = { LOCALAPPDATA: path.join(root, 'local') }
  // Source only exists under USERPROFILE, so detection must fall through the
  // empty LOCALAPPDATA candidate to it.
  env.USERPROFILE = path.join(root, 'profile')

  const first = await migrateHermesData({ env, userDataDir })
  assert.equal(first.sourceDir, source)
  assert.equal(first.backupDir, null)

  const before = snapshot(source)
  const second = await migrateHermesData({ env, userDataDir })
  // 2 sessions + 2 memory + 2 skills + 2 config + state.db + its WAL sidecar.
  assert.deepEqual(
    {
      sessions: second.sessions,
      db: second.db,
      memory: second.memory,
      config: second.config,
      skills: second.skills,
      skipped: second.skipped
    },
    { sessions: 0, db: 0, memory: 0, config: 0, skills: 0, skipped: 10 }
  )
  assert.equal(second.backupDir, null)
  assert.deepEqual(snapshot(source), before)
})

test('detectHermesHomes reports existence and importable data per candidate', async t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'hermes-migrate-'))
  t.after(() => fs.rmSync(root, { recursive: true, force: true }))

  const emptyHome = path.join(root, 'empty-home')
  fs.mkdirSync(emptyHome, { recursive: true })
  makeSourceHome(root)

  const detected = await detectHermesHomes({
    HERMES_HOME: emptyHome,
    APPDATA: path.join(root, 'roaming'),
    USERPROFILE: path.join(root, 'profile')
  })
  assert.deepEqual(
    detected.map(({ kind, exists, hasImportableData }) => ({ kind, exists, hasImportableData })),
    [
      { kind: 'HERMES_HOME', exists: true, hasImportableData: false },
      { kind: 'APPDATA', exists: false, hasImportableData: false },
      { kind: 'USERPROFILE', exists: true, hasImportableData: true }
    ]
  )
})

test('no source found returns zero counts and creates nothing', async t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'hermes-migrate-'))
  t.after(() => fs.rmSync(root, { recursive: true, force: true }))

  const userDataDir = path.join(root, 'userData')
  const result = await migrateHermesData({ env: { USERPROFILE: path.join(root, 'nobody') }, userDataDir })
  assert.deepEqual(
    {
      sessions: result.sessions,
      db: result.db,
      memory: result.memory,
      config: result.config,
      skills: result.skills,
      skipped: result.skipped
    },
    { sessions: 0, db: 0, memory: 0, config: 0, skills: 0, skipped: 0 }
  )
  assert.equal(result.sourceDir, null)
  assert.equal(result.backupDir, null)
  assert.equal(fs.existsSync(userDataDir), false)
})

test('symlinks inside the source are skipped, never followed', async t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'hermes-migrate-'))
  t.after(() => fs.rmSync(root, { recursive: true, force: true }))

  const source = path.join(root, 'profile', '.hermes')
  writeFile(source, 'memory/real.md', 'real')
  const outside = writeFile(root, 'outside-secret.txt', FAKE_SECRET)
  fs.symlinkSync(outside, path.join(source, 'memory', 'link.md'))

  const userDataDir = path.join(root, 'userData')
  const result = await migrateHermesData({ env: { USERPROFILE: path.join(root, 'profile') }, userDataDir })
  assert.equal(result.memory, 1)
  assert.equal(result.skipped, 1)
  assert.equal(fs.existsSync(path.join(userDataDir, 'hermes-data', 'memory', 'link.md')), false)
})

test('source and destination containing one another is refused', async t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'hermes-migrate-'))
  t.after(() => fs.rmSync(root, { recursive: true, force: true }))

  const source = makeSourceHome(root)
  await assert.rejects(migrateHermesData({ sourceDir: source, destDir: source }), /must not contain/)
  await assert.rejects(
    migrateHermesData({ sourceDir: source, destDir: path.join(source, 'hermes-data') }),
    /must not contain/
  )
})

test('readMigratedSessions parses json/jsonl, skips request_dump and bad files', async t => {
  const { readMigratedSessions } = require('./migrate.cjs')
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'hermes-migrate-parse-'))
  t.after(() => fs.rmSync(root, { recursive: true, force: true }))
  const dest = path.join(root, 'hermes-data')
  writeFile(dest, 'sessions/abc.jsonl', '{"role":"user","content":"你好","timestamp":1700000000}\n{"role":"assistant","content":"您好"}\nnot-json\n')
  writeFile(dest, 'sessions/session_xyz.json', JSON.stringify({ id: 'xyz', title: '旧会话', messages: [{ role: 'user', content: '问题' }] }))
  writeFile(dest, 'sessions/request_dump_xyz_1.json', JSON.stringify({ messages: [{ role: 'user', content: 'secret dump' }] }))
  writeFile(dest, 'sessions/broken.json', '{oops')
  const out = await readMigratedSessions(dest)
  assert.equal(out.parsed, 2)
  assert.equal(out.skipped, 1)
  const abc = out.sessions.find(s => s.id === 'abc')
  assert.equal(abc.messages.length, 2)
  assert.equal(abc.title, '你好')
  assert.equal(out.sessions.find(s => s.id === 'xyz').title, '旧会话')
})

test('新 userData (%APPDATA%\\Hermes Reformed) 不会把原版 %APPDATA%\\hermes 迁移源排除', async t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'hermes-migrate-coexist-'))
  t.after(() => fs.rmSync(root, { recursive: true, force: true }))
  const roaming = path.join(root, 'AppData', 'Roaming')
  const userData = path.join(roaming, 'Hermes Reformed')
  const source = path.join(roaming, 'hermes')
  writeFile(userData, 'connection.json', '{}')
  writeFile(source, 'sessions/old.jsonl', '{"role":"user","content":"hi"}\n')
  const out = await migrateHermesData({
    userDataDir: userData,
    env: { APPDATA: roaming },
    platform: 'win32'
  })
  assert.equal(out.sourceDir, source)
  assert.equal(out.sessions, 1)
})

function createStateDbFixture(dbPath, { withTables = true } = {}) {
  const { DatabaseSync } = require('node:sqlite')
  const db = new DatabaseSync(dbPath)
  if (withTables) {
    db.exec(`
      CREATE TABLE sessions (
        id TEXT PRIMARY KEY, title TEXT, model TEXT, cwd TEXT,
        started_at REAL, last_activity_at REAL, ended_at REAL,
        input_tokens INTEGER, output_tokens INTEGER, cache_read_tokens INTEGER,
        reasoning_tokens INTEGER, api_call_count INTEGER
      );
      CREATE TABLE messages (
        id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT, role TEXT,
        content TEXT, reasoning_content TEXT, timestamp REAL
      );
    `)
    db.prepare('INSERT INTO sessions (id, title, model, started_at, last_activity_at) VALUES (?,?,?,?,?)')
      .run('s1', 'committed', 'deepseek-v4.1-flash', 1700000000, 1700000100)
    db.prepare('INSERT INTO messages (session_id, role, content, timestamp) VALUES (?,?,?,?)')
      .run('s1', 'user', 'hello', 1700000010)
  }
  return db
}

test('readStateDbSessions only reports available after sessions/messages table+column validation', async t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'hermes-state-validate-'))
  t.after(() => fs.rmSync(root, { recursive: true, force: true }))

  const noTablesPath = path.join(root, 'no-tables.db')
  let db = createStateDbFixture(noTablesPath, { withTables: false })
  db.exec('CREATE TABLE other (id TEXT)')
  db.close()
  let out = await readStateDbSessions(noTablesPath)
  assert.equal(out.available, false, '缺表时 available 必须为 false')
  assert.equal(out.permanent, true, '缺表是永久错误')
  assert.match(out.error, /缺少 sessions\/messages 表/)

  const missingIdPath = path.join(root, 'missing-id.db')
  db = createStateDbFixture(missingIdPath, { withTables: false })
  db.exec('CREATE TABLE sessions (title TEXT); CREATE TABLE messages (session_id TEXT, role TEXT)')
  db.close()
  out = await readStateDbSessions(missingIdPath)
  assert.equal(out.available, false, 'sessions 缺 id 列时 available 必须为 false')
  assert.equal(out.permanent, true, '缺列是永久错误')
  assert.match(out.error, /缺少 id 列/)

  const missingRolePath = path.join(root, 'missing-role.db')
  db = createStateDbFixture(missingRolePath, { withTables: false })
  db.exec("CREATE TABLE sessions (id TEXT); CREATE TABLE messages (session_id TEXT, content TEXT)")
  db.close()
  out = await readStateDbSessions(missingRolePath)
  assert.equal(out.available, false, 'messages 缺必要列时 available 必须为 false')
  assert.equal(out.permanent, true, '缺必要列是永久错误')
  assert.match(out.error, /缺少必要列/)

  const goodPath = path.join(root, 'good.db')
  db = createStateDbFixture(goodPath)
  db.close()
  out = await readStateDbSessions(goodPath)
  assert.equal(out.available, true)
  assert.equal(out.permanent, false)
  assert.equal(out.error, null)
  assert.deepEqual(out.sessions.map(s => s.id), ['s1'])
})

test('readStateDbSessions handles hot journal snapshot without modifying source files', async t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'hermes-state-hot-journal-'))
  t.after(() => fs.rmSync(root, { recursive: true, force: true }))
  const dbPath = path.join(root, 'state.db')
  const { DatabaseSync } = require('node:sqlite')
  const db = new DatabaseSync(dbPath)
  db.exec('PRAGMA journal_mode = DELETE')
  db.exec(`
    CREATE TABLE sessions (
      id TEXT PRIMARY KEY, title TEXT, model TEXT, cwd TEXT,
      started_at REAL, last_activity_at REAL, ended_at REAL,
      input_tokens INTEGER, output_tokens INTEGER, cache_read_tokens INTEGER,
      reasoning_tokens INTEGER, api_call_count INTEGER
    );
    CREATE TABLE messages (
      id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT, role TEXT,
      content TEXT, reasoning_content TEXT, timestamp REAL
    );
  `)
  db.prepare('INSERT INTO sessions (id, title, started_at, last_activity_at) VALUES (?,?,?,?)')
    .run('committed', '已提交', 1700000000, 1700000100)
  db.prepare('INSERT INTO messages (session_id, role, content, timestamp) VALUES (?,?,?,?)')
    .run('committed', 'user', 'committed msg', 1700000010)
  // 开启事务并写入未提交数据：留下热 journal，模拟 Hermes 崩溃/仍在写入。
  db.exec('PRAGMA cache_size = 1')
  db.exec('BEGIN IMMEDIATE')
  db.prepare('INSERT INTO sessions (id, title, started_at, last_activity_at) VALUES (?,?,?,?)')
    .run('uncommitted', '未提交', 1700000200, 1700000300)
  db.prepare('INSERT INTO messages (session_id, role, content, timestamp) VALUES (?,?,?,?)')
    .run('uncommitted', 'user', 'uncommitted msg', 1700000210)

  const journalPath = `${dbPath}-journal`
  const hasJournal = fs.existsSync(journalPath) && fs.statSync(journalPath).size > 0
  assert.ok(hasJournal, '测试夹具应产生非空 -journal 文件')
  const beforeDb = fs.readFileSync(dbPath)
  const beforeJournal = fs.readFileSync(journalPath)

  try {
    const out = await readStateDbSessions(dbPath)
    assert.equal(out.error, null)
    assert.equal(out.available, true)
    assert.deepEqual(out.sessions.map(s => s.id), ['committed'], '热 journal 快照应只恢复已提交会话')
    assert.ok(beforeDb.equals(fs.readFileSync(dbPath)), '源 state.db 必须字节不变')
    assert.ok(beforeJournal.equals(fs.readFileSync(journalPath)), '源 -journal 必须字节不变')
  } finally {
    try { db.exec('ROLLBACK') } catch { /* ignore */ }
    db.close()
  }
})

test('readStateDbSessions reads a live WAL snapshot with busy_timeout and keeps source untouched', async t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'hermes-state-wal-'))
  t.after(() => fs.rmSync(root, { recursive: true, force: true }))
  const dbPath = path.join(root, 'state.db')
  const { DatabaseSync } = require('node:sqlite')
  const db = new DatabaseSync(dbPath)
  db.exec('PRAGMA journal_mode = WAL')
  db.exec(`
    CREATE TABLE sessions (
      id TEXT PRIMARY KEY, title TEXT, model TEXT, cwd TEXT,
      started_at REAL, last_activity_at REAL, ended_at REAL,
      input_tokens INTEGER, output_tokens INTEGER, cache_read_tokens INTEGER,
      reasoning_tokens INTEGER, api_call_count INTEGER
    );
    CREATE TABLE messages (
      id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT, role TEXT,
      content TEXT, reasoning_content TEXT, timestamp REAL
    );
  `)
  const insS = db.prepare('INSERT INTO sessions (id, title, started_at, last_activity_at) VALUES (?,?,?,?)')
  const insM = db.prepare('INSERT INTO messages (session_id, role, content, timestamp) VALUES (?,?,?,?)')
  insS.run('wal-1', 'WAL 会话一', 1700000000, 1700000100)
  insM.run('wal-1', 'user', 'wal msg 1', 1700000010)
  insS.run('wal-2', 'WAL 会话二', 1700000200, 1700000300)
  insM.run('wal-2', 'assistant', 'wal msg 2', 1700000210)
  const walPath = `${dbPath}-wal`
  assert.ok(fs.existsSync(walPath) && fs.statSync(walPath).size > 0, 'WAL 模式应有非空 -wal')
  // 保持写连接打开且有未提交事务：验证快照复制不依赖源库锁。
  db.exec('BEGIN IMMEDIATE')
  insS.run('wal-uncommitted', '未提交', 1700000400, 1700000500)

  const beforeDb = fs.readFileSync(dbPath)
  const beforeWal = fs.readFileSync(walPath)
  const beforeShm = fs.existsSync(`${dbPath}-shm`) ? fs.readFileSync(`${dbPath}-shm`) : null
  try {
    const out = await readStateDbSessions(dbPath)
    assert.equal(out.error, null)
    assert.equal(out.available, true)
    assert.deepEqual(out.sessions.map(s => s.id).sort(), ['wal-1', 'wal-2'])
    assert.equal(out.messages, 2)
    assert.ok(beforeDb.equals(fs.readFileSync(dbPath)), '源 state.db 必须字节不变')
    assert.ok(beforeWal.equals(fs.readFileSync(walPath)), '源 -wal 必须字节不变')
    if (beforeShm) assert.ok(beforeShm.equals(fs.readFileSync(`${dbPath}-shm`)), '源 -shm 必须字节不变')
  } finally {
    try { db.exec('ROLLBACK') } catch { /* ignore */ }
    db.close()
  }
})

test('migrate.cjs no longer carries stale state.db-not-parsed comments and sets busy_timeout', () => {
  const source = fs.readFileSync(path.resolve(__dirname, 'migrate.cjs'), 'utf8')
  assert.ok(!source.includes('NOT parsed here -- no sqlite dependency is bundled'))
  assert.ok(source.includes('PRAGMA busy_timeout'))
  assert.ok(source.includes("'-journal'"), 'WAL 快照应包含 -journal sidecar')
})


test('readStateDbSessions retry clears stale error after first transient failure and sets busy_timeout', async t => {
  const Module = require('node:module')
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'hermes-state-retry-'))
  t.after(() => fs.rmSync(root, { recursive: true, force: true }))
  const dbPath = path.join(root, 'state.db')
  let db = createStateDbFixture(dbPath)
  db.close()

  const { DatabaseSync: RealDatabaseSync } = require('node:sqlite')
  const originalLoad = Module._load
  let openAttempts = 0
  const busyTimeoutExecs = []
  class FlakyDatabaseSync extends RealDatabaseSync {
    constructor(...args) {
      openAttempts += 1
      if (openAttempts === 1) throw new Error('database is locked')
      super(...args)
    }
    exec(sql) {
      if (typeof sql === 'string' && sql.includes('PRAGMA busy_timeout')) busyTimeoutExecs.push(sql)
      return super.exec(sql)
    }
  }
  Module._load = function patchedLoad(request) {
    if (request === 'node:sqlite') {
      const real = originalLoad.apply(this, arguments)
      const wrapped = Object.create(real)
      wrapped.DatabaseSync = FlakyDatabaseSync
      return wrapped
    }
    return originalLoad.apply(this, arguments)
  }
  try {
    const out = await readStateDbSessions(dbPath)
    assert.equal(openAttempts, 2, '第一次瞬时失败后应重试一次')
    assert.equal(out.error, null, '重试成功后不得残留上次失败的 error')
    assert.equal(out.permanent, false)
    assert.equal(out.available, true)
    assert.deepEqual(out.sessions.map(s => s.id), ['s1'])
    assert.equal(out.messages, 1)
    assert.ok(busyTimeoutExecs.length >= 1, '重试成功的连接必须设置 PRAGMA busy_timeout')
    assert.ok(busyTimeoutExecs.every(sql => sql.includes('PRAGMA busy_timeout = 5000')))
  } finally {
    Module._load = originalLoad
  }
})

test('readStateDbSessions marks missing node:sqlite as permanent and does not retry', async t => {
  const Module = require('node:module')
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'hermes-state-nosqlite-'))
  t.after(() => fs.rmSync(root, { recursive: true, force: true }))
  const dbPath = path.join(root, 'state.db')
  const db = createStateDbFixture(dbPath)
  db.close()

  const originalLoad = Module._load
  let requireCalls = 0
  Module._load = function patchedLoad(request) {
    if (request === 'node:sqlite') {
      requireCalls += 1
      throw new Error('Cannot find module node:sqlite')
    }
    return originalLoad.apply(this, arguments)
  }
  try {
    const out = await readStateDbSessions(dbPath)
    assert.equal(requireCalls, 1, '永久错误不得进入重试循环')
    assert.equal(out.available, false)
    assert.equal(out.permanent, true)
    assert.match(out.error, /缺少 node:sqlite/)
  } finally {
    Module._load = originalLoad
  }
})

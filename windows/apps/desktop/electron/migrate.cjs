'use strict'

// Copy-only import of an existing (original Windows) Hermes home into this
// app's own data directory: <userData>/hermes-data.
//
// Safety properties:
// - This module only ever reads the source tree (stat / readdir / read for
//   hashing / copyFile from); it creates/modifies/deletes nothing in it.
//   (The desktop app's own log file lives under the official HERMES_HOME
//   by upstream design, so log lines may land in <source>/logs/ -- counts
//   and paths only, never contents.)
// - If a destination file already exists with different contents, the whole
//   existing destination tree is backed up to a sibling
//   "hermes-data.backup-<timestamp>" directory before anything is
//   overwritten.
// - Files that already exist at the destination with identical contents
//   (same size + sha256) are skipped, so re-running the import is a no-op.
// - Symlinks and non-regular files are skipped, never followed, so a link
//   inside the source cannot pull in files from outside the Hermes home.
// - File contents are never logged or returned. In particular .env is
//   copied as opaque bytes; only category counts are reported.
//
// Imported items (relative to the source Hermes home):
//   sessions/    -> sessions/    (counted per file under `sessions`)
//   memory/      -> memory/      (counted per file under `memory`)
//   skills/      -> skills/      (counted per file under `skills`)
//   config.yaml  -> config.yaml  (counted under `config`)
//   .env         -> .env         (counted under `config`)
//   state.db     -> state.db     (counted under `db`; -wal/-shm sidecars are
//                                 copied alongside when present so a live
//                                 WAL database stays consistent, but are not
//                                 counted separately)

const crypto = require('node:crypto')
const fs = require('node:fs')
const fsp = require('node:fs/promises')
const os = require('node:os')
const path = require('node:path')

const DIRECTORY_ITEMS = [
  { category: 'sessions', name: 'sessions' },
  { category: 'memory', name: 'memory' },
  { category: 'memory', name: 'memories' },
  { category: 'skills', name: 'skills' }
]

const FILE_ITEMS = [
  { category: 'config', name: 'config.yaml' },
  { category: 'config', name: '.env' },
  { category: 'memory', name: 'SOUL.md' },
  { category: 'db', name: 'state.db' },
  // SQLite sidecars: copied for consistency, counted as part of `db` above.
  { category: 'db', name: 'state.db-wal', sidecar: true },
  { category: 'db', name: 'state.db-shm', sidecar: true }
]

const IMPORTABLE_NAMES = [...DIRECTORY_ITEMS.map(item => item.name), ...FILE_ITEMS.map(item => item.name)]

function emptyCounts() {
  return { sessions: 0, db: 0, memory: 0, config: 0, skills: 0, skipped: 0 }
}

// Ordered candidate Hermes homes, highest priority first:
//   1. $HERMES_HOME
//   2. %LOCALAPPDATA%\hermes   (current Windows install location)
//   3. %APPDATA%\hermes
//   4. %USERPROFILE%\.hermes   (legacy location; falls back to $HOME/.hermes
//                               when USERPROFILE is unset, e.g. on Linux)
// Duplicates (same resolved path, case-insensitive on Windows) are removed,
// keeping the highest-priority occurrence. Pure: does not touch the disk.
function candidateHermesHomes(env = process.env, options = {}) {
  const platform = options.platform || process.platform
  const candidates = []

  const push = (kind, candidate) => {
    if (!candidate) return
    candidates.push({ kind, path: path.resolve(String(candidate)) })
  }

  push('HERMES_HOME', env.HERMES_HOME)
  if (env.LOCALAPPDATA) push('LOCALAPPDATA', path.join(env.LOCALAPPDATA, 'hermes'))
  if (env.APPDATA) push('APPDATA', path.join(env.APPDATA, 'hermes'))
  const profile = env.USERPROFILE || options.homeDir || env.HOME
  if (profile) push('USERPROFILE', path.join(profile, '.hermes'))

  const seen = new Set()
  return candidates.filter(candidate => {
    const key = platform === 'win32' ? candidate.path.toLowerCase() : candidate.path
    if (seen.has(key)) return false
    seen.add(key)
    return true
  })
}

async function statOrNull(target) {
  try {
    return await fsp.lstat(target)
  } catch {
    return null
  }
}

async function hasImportableData(dir) {
  for (const name of IMPORTABLE_NAMES) {
    if (await statOrNull(path.join(dir, name))) return true
  }
  return false
}

// Candidates annotated with existence / importable-data flags.
function isExcluded(candidatePath, options) {
  const platform = options.platform || process.platform
  const norm = value => (platform === 'win32' ? path.resolve(value).toLowerCase() : path.resolve(value))
  const candidate = norm(candidatePath)
  return (options.excludeDirs || []).some(dir => {
    if (!dir) return false
    const excluded = norm(dir)
    // Equal, or one containing the other: e.g. %APPDATA%\hermes is the
    // Electron userData dir (%APPDATA%\Hermes, case-insensitive) itself.
    return candidate === excluded || isWithin(excluded, candidate) || isWithin(candidate, excluded)
  })
}

async function detectHermesHomes(env = process.env, options = {}) {
  const detected = []
  for (const candidate of candidateHermesHomes(env, options)) {
    if (isExcluded(candidate.path, options)) continue
    const stat = await statOrNull(candidate.path)
    const exists = Boolean(stat && stat.isDirectory())
    detected.push({
      ...candidate,
      exists,
      hasImportableData: exists ? await hasImportableData(candidate.path) : false
    })
  }
  return detected
}

// First candidate that exists and actually holds importable data; otherwise
// the first existing candidate; otherwise null.
async function findHermesHome(env = process.env, options = {}) {
  const detected = await detectHermesHomes(env, options)
  return detected.find(candidate => candidate.hasImportableData) || detected.find(candidate => candidate.exists) || null
}

function isWithin(parent, child) {
  const relative = path.relative(parent, child)
  return relative === '' || (!relative.startsWith('..' + path.sep) && relative !== '..' && !path.isAbsolute(relative))
}

async function hashFile(filePath) {
  const hash = crypto.createHash('sha256')
  for await (const chunk of fs.createReadStream(filePath)) hash.update(chunk)
  return hash.digest('hex')
}

// Build the copy plan without writing anything: one entry per source file,
// classified as 'copy' (new or changed), 'identical' (dedupe skip) or
// 'skip' (symlink / non-regular file).
async function planImport(sourceDir, destDir) {
  const plan = []

  const planFile = async (category, sourcePath, destPath, sidecar) => {
    const sourceStat = await statOrNull(sourcePath)
    if (!sourceStat) return
    if (!sourceStat.isFile()) {
      plan.push({ action: 'skip', category, sourcePath, destPath, sidecar })
      return
    }
    const destStat = await statOrNull(destPath)
    if (destStat && destStat.isFile() && destStat.size === sourceStat.size) {
      const [sourceHash, destHash] = await Promise.all([hashFile(sourcePath), hashFile(destPath)])
      if (sourceHash === destHash) {
        plan.push({ action: 'identical', category, sourcePath, destPath, sidecar })
        return
      }
    }
    plan.push({
      action: 'copy',
      category,
      sourcePath,
      destPath,
      sidecar,
      overwrites: Boolean(destStat),
      mtime: sourceStat.mtime
    })
  }

  const planDirectory = async (category, sourcePath, destPath) => {
    const stat = await statOrNull(sourcePath)
    if (!stat) return
    if (!stat.isDirectory()) {
      plan.push({ action: 'skip', category, sourcePath, destPath, sidecar: false })
      return
    }
    const entries = await fsp.readdir(sourcePath, { withFileTypes: true })
    entries.sort((a, b) => a.name.localeCompare(b.name))
    for (const entry of entries) {
      const childSource = path.join(sourcePath, entry.name)
      const childDest = path.join(destPath, entry.name)
      if (entry.isDirectory()) {
        await planDirectory(category, childSource, childDest)
      } else if (entry.isFile()) {
        await planFile(category, childSource, childDest, false)
      } else {
        // Symlink, socket, FIFO, ...: never follow, never copy.
        plan.push({ action: 'skip', category, sourcePath: childSource, destPath: childDest, sidecar: false })
      }
    }
  }

  for (const item of DIRECTORY_ITEMS) {
    await planDirectory(item.category, path.join(sourceDir, item.name), path.join(destDir, item.name))
  }
  for (const item of FILE_ITEMS) {
    await planFile(item.category, path.join(sourceDir, item.name), path.join(destDir, item.name), Boolean(item.sidecar))
  }
  return plan
}

function backupTimestamp(now) {
  const pad = value => String(value).padStart(2, '0')
  return (
    `${now.getFullYear()}${pad(now.getMonth() + 1)}${pad(now.getDate())}` +
    `-${pad(now.getHours())}${pad(now.getMinutes())}${pad(now.getSeconds())}`
  )
}

// Copy the existing destination tree aside. Returns the backup path, or null
// when there is nothing to back up. Never deletes the original.
async function backupExisting(destDir, now) {
  const stat = await statOrNull(destDir)
  if (!stat) return null
  if (stat.isDirectory() && (await fsp.readdir(destDir)).length === 0) return null

  const base = `${destDir}.backup-${backupTimestamp(now)}`
  let backupDir = base
  for (let suffix = 1; await statOrNull(backupDir); suffix += 1) {
    backupDir = `${base}-${suffix}`
  }
  await fsp.cp(destDir, backupDir, { recursive: true, dereference: false })
  return backupDir
}

async function copyFileAtomically(sourcePath, destPath, mtime) {
  await fsp.mkdir(path.dirname(destPath), { recursive: true })
  const tempPath = `${destPath}.migrate-tmp-${process.pid}-${crypto.randomBytes(6).toString('hex')}`
  try {
    await fsp.copyFile(sourcePath, tempPath)
    await fsp.rename(tempPath, destPath)
  } catch (error) {
    await fsp.rm(tempPath, { force: true }).catch(() => {})
    throw error
  }
  if (mtime) await fsp.utimes(destPath, mtime, mtime).catch(() => {})
  if (path.basename(destPath) === '.env') await fsp.chmod(destPath, 0o600).catch(() => {})
}

// Import an existing Hermes home into <userDataDir>/hermes-data (or an
// explicit destDir). Copy-only: the source is never modified.
//
// Options:
//   env         environment for detection (default process.env)
//   sourceDir   explicit source Hermes home (skips detection)
//   userDataDir Electron app.getPath('userData'); dest is <userDataDir>/hermes-data
//   destDir     explicit destination (overrides userDataDir)
//   now         Date used for the backup suffix (default new Date())
//   logger      optional fn(string); receives counts/paths only, never contents
//
// Resolves to { sessions, db, memory, config, skills, skipped,
//               sourceDir, destDir, backupDir }
// where the first six are file counts copied per category (`skipped` counts
// identical duplicates plus symlinks/non-regular files). When no source is
// found, all counts are 0 and sourceDir is null; nothing is created.
async function migrateHermesData(options = {}) {
  const env = options.env || process.env
  const logger = typeof options.logger === 'function' ? options.logger : null
  const destDir = options.destDir
    ? path.resolve(options.destDir)
    : options.userDataDir
      ? path.join(path.resolve(options.userDataDir), 'hermes-data')
      : null
  if (!destDir) throw new Error('migrateHermesData requires userDataDir or destDir')

  let sourceDir = options.sourceDir ? path.resolve(options.sourceDir) : null
  if (!sourceDir) {
    const excludeDirs = [...(options.excludeDirs || []), ...(options.userDataDir ? [options.userDataDir] : [])]
    const found = await findHermesHome(env, { ...options, excludeDirs })
    sourceDir = found ? found.path : null
  }

  const counts = emptyCounts()
  if (!sourceDir) {
    logger?.('[migrate] no existing Hermes home found; nothing to import')
    return { ...counts, sourceDir: null, destDir, backupDir: null }
  }

  if (isWithin(sourceDir, destDir) || isWithin(destDir, sourceDir)) {
    throw new Error('Hermes migration source and destination must not contain one another')
  }

  const plan = await planImport(sourceDir, destDir)

  // Back up the existing destination before the first overwrite. A pure
  // add / all-identical run overwrites nothing and needs no backup.
  let backupDir = null
  if (plan.some(entry => entry.action === 'copy' && entry.overwrites)) {
    backupDir = await backupExisting(destDir, options.now || new Date())
    if (backupDir) {
      logger?.(`[migrate] backed up existing data to ${backupDir}`)
      // Bound disk growth from repeated manual re-imports: keep newest 3
      // of our own hermes-data.backup-* siblings, prune older ones.
      try {
        const parent = path.dirname(destDir)
        const prefix = `${path.basename(destDir)}.backup-`
        const backups = (await fsp.readdir(parent)).filter(name => name.startsWith(prefix)).sort()
        for (const stale of backups.slice(0, Math.max(0, backups.length - 3))) {
          await fsp.rm(path.join(parent, stale), { recursive: true, force: true })
        }
      } catch { /* retention is best-effort */ }
    }
  }

  for (const entry of plan) {
    if (entry.action !== 'copy') {
      counts.skipped += 1
      continue
    }
    await copyFileAtomically(entry.sourcePath, entry.destPath, entry.mtime)
    if (!entry.sidecar) counts[entry.category] += 1
  }

  logger?.(
    `[migrate] imported from ${sourceDir}: sessions=${counts.sessions} db=${counts.db} ` +
      `memory=${counts.memory} config=${counts.config} skills=${counts.skills} skipped=${counts.skipped}`
  )
  return { ...counts, sourceDir, destDir, backupDir }
}


// Best-effort parse of migrated session transcripts under
// <destDir>/sessions/*.json|*.jsonl into adapter-ready sessions.
// state.db (SQLite, where official Hermes keeps most sessions) is copied by
// migrateHermesData and parsed separately by readStateDbSessions (node:sqlite
// on a read-only snapshot); this function only handles JSON/JSONL files.
// request_dump_* files are skipped (debug dumps, may carry secrets).
// Caps bound memory on pathological trees. Contents are never logged.
const MAX_SESSION_FILES = 1000
const MAX_SESSION_FILE_BYTES = 32 * 1024 * 1024
const MAX_MESSAGES_PER_SESSION = 5000
const MAX_TOTAL_SESSION_BYTES = 64 * 1024 * 1024
const MAX_TOTAL_MESSAGES = 20000

function normalizeImportedMessage(record) {
  if (!record || typeof record !== 'object') return null
  const role = record.role
  if (!['user', 'assistant', 'system', 'tool'].includes(role)) return null
  let content = ''
  if (typeof record.content === 'string') content = record.content
  else if (Array.isArray(record.content)) {
    content = record.content.map(part => (typeof part === 'string' ? part : String(part?.text || ''))).join('')
  } else if (typeof record.text === 'string') content = record.text
  if (!content) return null
  const ts = Number(record.timestamp ?? record.created_at ?? record.ts)
  return { role, content, timestamp: Number.isFinite(ts) && ts > 0 ? ts : null }
}

function sessionFromRecords(idHint, meta, records) {
  const messages = records.map(normalizeImportedMessage).filter(Boolean).slice(0, MAX_MESSAGES_PER_SESSION)
  if (!messages.length) return null
  const firstUser = messages.find(m => m.role === 'user')
  const title =
    (typeof meta.title === 'string' && meta.title.trim()) ||
    (firstUser ? firstUser.content.replace(/\s+/g, ' ').trim().slice(0, 60) : null)
  const stamps = messages.map(m => m.timestamp).filter(Boolean)
  return {
    id: String(meta.id || meta.session_id || idHint || ''),
    title: title || null,
    model: typeof meta.model === 'string' ? meta.model : null,
    cwd: typeof meta.cwd === 'string' ? meta.cwd : null,
    started_at: Number(meta.started_at) > 0 ? Number(meta.started_at) : stamps[0] || null,
    last_active: Number(meta.last_active) > 0 ? Number(meta.last_active) : stamps[stamps.length - 1] || null,
    messages
  }
}

async function readMigratedSessions(destDir) {
  const sessionsDir = path.join(path.resolve(destDir), 'sessions')
  const result = { sessions: [], files: 0, parsed: 0, skipped: 0 }
  let entries
  try {
    entries = await fsp.readdir(sessionsDir, { withFileTypes: true })
  } catch {
    return result
  }
  const allFiles = entries
    .filter(e => e.isFile() && /\.(json|jsonl)$/i.test(e.name) && !e.name.startsWith('request_dump_'))
    .sort((a, b) => a.name.localeCompare(b.name))
  const files = allFiles.slice(0, MAX_SESSION_FILES)
  result.files = allFiles.length
  result.skipped += allFiles.length - files.length
  let totalBytes = 0
  let totalMessages = 0
  for (const entry of files) {
    const filePath = path.join(sessionsDir, entry.name)
    try {
      const stat = await fsp.stat(filePath)
      if (stat.size > MAX_SESSION_FILE_BYTES || totalBytes + stat.size > MAX_TOTAL_SESSION_BYTES) {
        result.skipped += 1
        continue
      }
      totalBytes += stat.size
      const text = await fsp.readFile(filePath, 'utf8')
      const idHint = entry.name.replace(/\.(json|jsonl)$/i, '').replace(/^session_/, '')
      let session = null
      if (/\.jsonl$/i.test(entry.name)) {
        const records = []
        for (const line of text.split(/\r?\n/)) {
          if (!line.trim()) continue
          try { records.push(JSON.parse(line)) } catch { /* skip bad line */ }
        }
        session = sessionFromRecords(idHint, {}, records)
      } else {
        const parsed = JSON.parse(text)
        if (Array.isArray(parsed)) session = sessionFromRecords(idHint, {}, parsed)
        else if (parsed && typeof parsed === 'object') {
          const meta = parsed.session && typeof parsed.session === 'object' ? { ...parsed.session, ...parsed } : parsed
          const records = Array.isArray(parsed.messages) ? parsed.messages : [parsed]
          session = sessionFromRecords(idHint, meta, records)
        }
      }
      if (session && totalMessages + session.messages.length > MAX_TOTAL_MESSAGES) {
        session.messages = session.messages.slice(0, Math.max(0, MAX_TOTAL_MESSAGES - totalMessages))
        if (!session.messages.length) session = null
      }
      if (session) {
        totalMessages += session.messages.length
        result.sessions.push(session)
        result.parsed += 1
      }
      else result.skipped += 1
    } catch {
      result.skipped += 1
    }
  }
  return result
}


// ---------- 配置 / 技能 / 记忆（迁移解析，只读副本目录） ----------
// 轻量 YAML 子集解析：仅支持映射、块序列、行内列表与标量，足够读取
// Hermes config.yaml 的模型/安全/显示等标量配置；不依赖第三方库。
function stripYamlComment(line) {
  let quote = null
  for (let i = 0; i < line.length; i += 1) {
    const ch = line[i]
    if (quote) {
      if (ch === quote && line[i - 1] !== '\\') quote = null
    } else if (ch === '"' || ch === "'") {
      quote = ch
    } else if (ch === '#' && (i === 0 || /\s/.test(line[i - 1]))) {
      return line.slice(0, i)
    }
  }
  return line
}

function parseYamlScalar(raw) {
  const s = String(raw || '').trim()
  if (!s) return ''
  if ((s.startsWith('"') && s.endsWith('"')) || (s.startsWith("'") && s.endsWith("'"))) {
    const inner = s.slice(1, -1)
    return s.startsWith('"') ? inner.replace(/\\n/g, '\n').replace(/\\"/g, '"').replace(/\\\\/g, '\\') : inner.replace(/''/g, "'")
  }
  if (s.startsWith('[') && s.endsWith(']')) {
    const body = s.slice(1, -1).trim()
    if (!body) return []
    const out = []
    let cur = ''
    let quote = null
    for (const ch of body) {
      if (quote) { cur += ch; if (ch === quote) quote = null; continue }
      if (ch === '"' || ch === "'") { quote = ch; cur += ch; continue }
      if (ch === ',') { out.push(parseYamlScalar(cur)); cur = ''; continue }
      cur += ch
    }
    if (cur.trim()) out.push(parseYamlScalar(cur))
    return out
  }
  if (/^(true|yes|on)$/i.test(s)) return true
  if (/^(false|no|off)$/i.test(s)) return false
  if (/^(null|~)$/i.test(s)) return null
  if (/^[+-]?\d+(?:\.\d+)?$/.test(s)) return Number(s)
  return s
}

function parseSimpleYaml(text) {
  const lines = []
  for (const raw of String(text || '').split(/\r?\n/)) {
    const cleaned = stripYamlComment(raw).replace(/\s+$/, '')
    if (!cleaned.trim() || cleaned.trim() === '---' || cleaned.trim() === '...') continue
    if (cleaned.trim().startsWith('%YAML')) continue
    const indent = cleaned.match(/^ */)[0].length
    lines.push({ indent, content: cleaned.slice(indent) })
  }
  const findColon = content => {
    let quote = null
    for (let i = 0; i < content.length; i += 1) {
      const ch = content[i]
      if (quote) { if (ch === quote && content[i - 1] !== '\\') quote = null; continue }
      if (ch === '"' || ch === "'") { quote = ch; continue }
      if (ch === ':' && (i === content.length - 1 || /\s/.test(content[i + 1]))) return i
    }
    return -1
  }
  const parseBlock = (start, indent) => {
    if (start >= lines.length) return [null, start]
    const first = lines[start]
    if (first.content === '-' || first.content.startsWith('- ')) return parseSeq(start, indent)
    if (first.indent < indent) return [null, start]
    const obj = {}
    let i = start
    while (i < lines.length) {
      const line = lines[i]
      if (line.indent < indent) break
      if (line.indent > indent) { i += 1; continue }
      if (line.content === '-' || line.content.startsWith('- ')) break
      const colon = findColon(line.content)
      if (colon < 0) { i += 1; continue }
      const rawKey = line.content.slice(0, colon).trim()
      const key = String(parseYamlScalar(rawKey))
      if (!key || key === '__proto__' || key === 'constructor' || key === 'prototype') { i += 1; continue }
      const rest = line.content.slice(colon + 1).trim()
      if (rest) {
        obj[key] = parseYamlScalar(rest)
        i += 1
        continue
      }
      const next = lines[i + 1]
      if (next && next.indent > indent) {
        const [value, nextIndex] = parseBlock(i + 1, next.indent)
        obj[key] = value
        i = nextIndex
      } else {
        obj[key] = null
        i += 1
      }
    }
    return [obj, i]
  }
  const parseSeq = (start, indent) => {
    const arr = []
    let i = start
    while (i < lines.length) {
      const line = lines[i]
      if (line.indent !== indent || !(line.content === '-' || line.content.startsWith('- '))) break
      const rest = line.content === '-' ? '' : line.content.slice(2).trim()
      if (!rest) {
        const next = lines[i + 1]
        if (next && next.indent > indent) {
          const [value, nextIndex] = parseBlock(i + 1, next.indent)
          arr.push(value)
          i = nextIndex
        } else { arr.push(null); i += 1 }
        continue
      }
      const colon = findColon(rest)
      if (colon > 0 && !rest.startsWith('"') && !rest.startsWith("'")) {
        // 简单的内联映射项：- key: value（后续缩进键并入同一对象）
        const obj = {}
        const key = String(parseYamlScalar(rest.slice(0, colon).trim()))
        const tail = rest.slice(colon + 1).trim()
        if (key && !['__proto__', 'constructor', 'prototype'].includes(key)) {
          if (tail) obj[key] = parseYamlScalar(tail)
          else {
            const next = lines[i + 1]
            if (next && next.indent > indent) {
              const [value, nextIndex] = parseBlock(i + 1, next.indent)
              obj[key] = value
              i = nextIndex
              arr.push(obj)
              continue
            }
            obj[key] = null
          }
        }
        arr.push(obj)
        i += 1
        continue
      }
      arr.push(parseYamlScalar(rest))
      i += 1
    }
    return [arr, i]
  }
  try {
    const [value] = parseBlock(0, lines[0]?.indent ?? 0)
    return value && typeof value === 'object' ? value : {}
  } catch {
    return {}
  }
}

function pickDefined(out, pathValue, target, key) {
  if (pathValue === undefined) return
  if (pathValue === null) return
  if (typeof pathValue === 'object' && !Array.isArray(pathValue)) return
  const parts = target.split('.')
  let cur = out
  for (let i = 0; i < parts.length - 1; i += 1) {
    if (!cur[parts[i]] || typeof cur[parts[i]] !== 'object') cur[parts[i]] = {}
    cur = cur[parts[i]]
  }
  cur[parts[parts.length - 1]] = pathValue
  void key
}

// 读取 config.yaml 的模型与桌面设置子集。返回 { found, model, config }。
// 仅解析白名单字段，未知/敏感内容不进入适配层配置。
async function readMigratedConfig(destDir) {
  const configPath = path.join(path.resolve(destDir), 'config.yaml')
  const result = { found: false, model: null, config: {} }
  let text
  try {
    const stat = await fsp.stat(configPath)
    if (!stat.isFile() || stat.size > 8 * 1024 * 1024) return result
    text = await fsp.readFile(configPath, 'utf8')
  } catch {
    return result
  }
  result.found = true
  const doc = parseSimpleYaml(text)
  const get = (key, fallback) => {
    const parts = key.split('.')
    let cur = doc
    for (const part of parts) {
      if (!cur || typeof cur !== 'object' || !(part in cur)) return fallback
      cur = cur[part]
    }
    return cur === undefined ? fallback : cur
  }
  const modelSection = doc.model
  const modelValue = typeof modelSection === 'string'
    ? modelSection
    : (modelSection && typeof modelSection === 'object' ? (modelSection.default ?? modelSection.model ?? modelSection.name) : null)
  if (typeof modelValue === 'string' && modelValue.trim() && modelValue.trim() !== 'default') result.model = modelValue.trim()

  const mapping = [
    ['timezone', 'timezone'],
    ['agent.max_turns', 'agent.max_turns'],
    ['agent.reasoning_effort', 'agent.reasoning_effort'],
    ['agent.service_tier', 'agent.service_tier'],
    ['agent.image_input_mode', 'agent.image_input_mode'],
    ['agent.api_max_retries', 'agent.api_max_retries'],
    ['agent.tool_use_enforcement', 'agent.tool_use_enforcement'],
    ['display.personality', 'display.personality'],
    ['display.show_reasoning', 'display.show_reasoning'],
    ['terminal.cwd', 'terminal.cwd'],
    ['memory.memory_enabled', 'memory.memory_enabled'],
    ['memory.user_profile_enabled', 'memory.user_profile_enabled'],
    ['memory.memory_char_limit', 'memory.memory_char_limit'],
    ['memory.user_char_limit', 'memory.user_char_limit'],
    ['memory.provider', 'memory.provider'],
    ['notifications.enabled', 'notifications.enabled'],
    ['notifications.task_complete', 'notifications.task_complete'],
    ['notifications.error', 'notifications.error'],
    ['notifications.sound', 'notifications.sound'],
    ['approvals.mode', 'approvals.mode'],
    ['approvals.timeout', 'approvals.timeout'],
    ['approvals.mcp_reload_confirm', 'approvals.mcp_reload_confirm'],
    ['command_allowlist', 'command_allowlist'],
    ['security.redact_secrets', 'security.redact_secrets'],
    ['security.allow_private_urls', 'security.allow_private_urls'],
    ['browser.allow_private_urls', 'browser.allow_private_urls'],
    ['browser.auto_local_for_private_urls', 'browser.auto_local_for_private_urls'],
    ['checkpoints.enabled', 'checkpoints.enabled'],
    ['checkpoints.max_snapshots', 'checkpoints.max_snapshots'],
    ['voice.record_key', 'voice.record_key'],
    ['voice.max_recording_seconds', 'voice.max_recording_seconds'],
    ['stt.enabled', 'stt.enabled'],
    ['stt.local.model', 'stt.local.model'],
    ['stt.local.language', 'stt.local.language'],
    ['stt.elevenlabs.model_id', 'stt.elevenlabs.model_id'],
    ['stt.elevenlabs.language_code', 'stt.elevenlabs.language_code'],
    ['stt.elevenlabs.tag_audio_events', 'stt.elevenlabs.tag_audio_events'],
    ['stt.elevenlabs.diarize', 'stt.elevenlabs.diarize'],
    ['tts.provider', 'tts.provider'],
    ['tts.edge.voice', 'tts.edge.voice'],
    ['tts.openai.model', 'tts.openai.model'],
    ['tts.openai.voice', 'tts.openai.voice'],
    ['tts.elevenlabs.voice_id', 'tts.elevenlabs.voice_id'],
    ['tts.elevenlabs.model_id', 'tts.elevenlabs.model_id'],
    ['context.engine', 'context.engine'],
    ['compression.enabled', 'compression.enabled'],
    ['compression.threshold', 'compression.threshold'],
    ['compression.target_ratio', 'compression.target_ratio'],
    ['compression.protect_last_n', 'compression.protect_last_n'],
    ['tool_output.max_bytes', 'tool_output.max_bytes'],
    ['tool_output.max_lines', 'tool_output.max_lines'],
    ['tool_output.max_line_length', 'tool_output.max_line_length'],
    ['code_execution.mode', 'code_execution.mode'],
    ['fallback_providers', 'fallback_providers'],
    ['toolsets', 'toolsets'],
    ['file_read_max_chars', 'file_read_max_chars'],
    ['delegation.model', 'delegation.model'],
    ['delegation.provider', 'delegation.provider'],
    ['delegation.max_iterations', 'delegation.max_iterations'],
    ['delegation.max_concurrent_children', 'delegation.max_concurrent_children'],
    ['delegation.child_timeout_seconds', 'delegation.child_timeout_seconds'],
    ['delegation.reasoning_effort', 'delegation.reasoning_effort']
  ]
  for (const [sourceKey, targetKey] of mapping) {
    const value = get(sourceKey, undefined)
    if (Array.isArray(value)) {
      if (value.every(v => typeof v === 'string' || typeof v === 'number' || typeof v === 'boolean')) {
        pickDefined(result.config, value.map(v => String(v)), targetKey)
      }
    } else {
      pickDefined(result.config, value, targetKey)
    }
  }
  // 兼容 approvals 下的 command_allowlist
  if (result.config.command_allowlist === undefined) {
    const alt = get('approvals.command_allowlist', undefined)
    if (Array.isArray(alt)) pickDefined(result.config, alt.map(String), 'command_allowlist')
  }
  return result
}

function parseSkillFrontmatter(text) {
  const m = String(text || '').match(/^---\s*\r?\n([\s\S]*?)\r?\n---\s*(?:\r?\n|$)/)
  if (!m) return { meta: {}, body: String(text || '') }
  const meta = {}
  let nested = null
  for (const rawLine of m[1].split(/\r?\n/)) {
    if (!rawLine.trim() || rawLine.trim().startsWith('#')) continue
    const indent = rawLine.match(/^ */)[0].length
    const line = stripYamlComment(rawLine).trim()
    if (!line) continue
    const colon = line.indexOf(':')
    if (colon < 0) continue
    const key = line.slice(0, colon).trim()
    const value = line.slice(colon + 1).trim()
    if (indent === 0) {
      if (!value) { nested = key; meta[key] = {}; continue }
      nested = null
      meta[key] = parseYamlScalar(value)
    } else if (nested && meta[nested] && typeof meta[nested] === 'object') {
      if (!value) meta[nested][key] = {}
      else meta[nested][key] = parseYamlScalar(value)
    }
  }
  return { meta, body: String(text || '').slice(m[0].length) }
}

// 读取迁移副本里的技能目录（skills/**/SKILL.md），提取 frontmatter。
async function readMigratedSkills(destDir, options = {}) {
  const root = path.join(path.resolve(destDir), 'skills')
  const result = { skills: [], files: 0, skipped: 0 }
  const maxFiles = options.maxFiles || 1000
  const maxDepth = options.maxDepth || 4
  const maxBytes = options.maxBytes || 256 * 1024
  const seen = new Set()
  const walk = async (dir, depth) => {
    if (depth > maxDepth || result.files >= maxFiles) return
    let entries
    try {
      entries = await fsp.readdir(dir, { withFileTypes: true })
    } catch { return }
    entries.sort((a, b) => a.name.localeCompare(b.name))
    for (const entry of entries) {
      if (result.files >= maxFiles) return
      const full = path.join(dir, entry.name)
      if (entry.isDirectory()) {
        await walk(full, depth + 1)
        continue
      }
      if (!entry.isFile() || entry.name !== 'SKILL.md') continue
      result.files += 1
      try {
        const stat = await fsp.stat(full)
        if (!stat.isFile() || stat.size > maxBytes) { result.skipped += 1; continue }
        const text = await fsp.readFile(full, 'utf8')
        const { meta, body } = parseSkillFrontmatter(text)
        const relative = path.relative(root, full).split(path.sep)
        const dirParts = relative.slice(0, -1)
        const name = String(meta.name || dirParts[dirParts.length - 1] || '').trim()
        if (!name || seen.has(name)) { result.skipped += 1; continue }
        let description = typeof meta.description === 'string' ? meta.description.trim() : ''
        if (!description) {
          const line = body.split(/\r?\n/).map(l => l.trim()).find(l => l && !l.startsWith('#'))
          description = line ? line.slice(0, 160) : ''
        }
        const nestedMeta = meta.metadata && typeof meta.metadata === 'object' ? meta.metadata : {}
        const hermesMeta = nestedMeta.hermes && typeof nestedMeta.hermes === 'object' ? nestedMeta.hermes : {}
        const category = String(meta.category || hermesMeta.category || dirParts[0] || 'other').trim() || 'other'
        seen.add(name)
        result.skills.push({ name, description: description.slice(0, 500), category: category.slice(0, 64), enabled: true })
      } catch {
        result.skipped += 1
      }
    }
  }
  await walk(root, 0)
  result.skills.sort((a, b) => a.category.localeCompare(b.category) || a.name.localeCompare(b.name))
  return result
}

// 读取迁移副本里的 SOUL.md 与 memory/、memories/ 下的 markdown 文本，
// 合并进默认档案 SOUL（桌面 GUI 唯一可见的记忆/人格编辑处）。不记内容。
async function readMigratedMemory(destDir, options = {}) {
  const root = path.resolve(destDir)
  const maxFileBytes = options.maxFileBytes || 256 * 1024
  const maxTotalChars = options.maxTotalChars || 32000
  const parts = []
  let files = 0
  const readOne = async filePath => {
    try {
      const stat = await fsp.stat(filePath)
      if (!stat.isFile() || stat.size === 0 || stat.size > maxFileBytes) return null
      const text = await fsp.readFile(filePath, 'utf8')
      files += 1
      return text.trim()
    } catch { return null }
  }
  const soul = await readOne(path.join(root, 'SOUL.md'))
  if (soul) parts.push(soul)
  const dirs = ['memory', 'memories']
  for (const dirName of dirs) {
    const dir = path.join(root, dirName)
    let entries
    try { entries = await fsp.readdir(dir, { withFileTypes: true }) } catch { continue }
    entries.sort((a, b) => a.name.localeCompare(b.name))
    for (const entry of entries) {
      if (!entry.isFile()) continue
      if (!/\.(md|txt)$/i.test(entry.name) || entry.name.startsWith('.')) continue
      if (/\.lock$/i.test(entry.name)) continue
      const text = await readOne(path.join(dir, entry.name))
      if (text) parts.push(`【${dirName}/${entry.name}】\n${text}`)
    }
  }
  let combined = parts.join('\n\n').trim()
  if (combined.length > maxTotalChars) combined = `${combined.slice(0, maxTotalChars)}\n…（已截断）`
  return { soul: combined, files }
}

// ---------- state.db 真实解析（node:sqlite，只读源，WAL/热日志先复制快照） ----------
const STATE_DB_BUSY_TIMEOUT_MS = 5000
const STATE_DB_READ_ATTEMPTS = 3
const STATE_DB_SIDECAR_SUFFIXES = ['-wal', '-shm', '-journal']

function toSec(value) {
  const n = typeof value === 'number' ? value : Number(value)
  if (!Number.isFinite(n) || n <= 0) return 0
  return n > 1e11 ? Math.floor(n / 1000) : Math.floor(n)
}

function safeMessageContent(content, reasoning, maxChars) {
  let text = ''
  if (typeof content === 'string') text = content
  else if (content !== null && content !== undefined) {
    try { text = typeof content === 'object' ? JSON.stringify(content) : String(content) } catch { text = '' }
  }
  if (!text && typeof reasoning === 'string') text = reasoning
  if (!text) return ''
  return text.length > maxChars ? `${text.slice(0, maxChars)}\n…（已截断）` : text
}

async function stateDbSidecarSize(dbPath, suffix) {
  try {
    const st = await fsp.stat(`${dbPath}${suffix}`)
    return st.isFile() ? st.size : null
  } catch {
    return null
  }
}

async function stateDbSignature(dbPath) {
  const parts = []
  for (const suffix of ['', ...STATE_DB_SIDECAR_SUFFIXES]) {
    try {
      const st = await fsp.stat(`${dbPath}${suffix}`)
      parts.push(`${suffix}:${st.isFile() ? st.size : -1}:${st.mtimeMs}`)
    } catch {
      parts.push(`${suffix}:missing`)
    }
  }
  return parts.join('|')
}

async function copyStateDbSnapshot(dbPath, destPath) {
  for (const suffix of ['', ...STATE_DB_SIDECAR_SUFFIXES]) {
    try {
      await fsp.copyFile(`${dbPath}${suffix}`, `${destPath}${suffix}`)
    } catch (error) {
      // 非主库的 sidecar 可能不存在；主库复制失败必须抛出。
      if (suffix && error && error.code === 'ENOENT') continue
      throw error
    }
  }
}

// 复制期间源库可能被正在运行的 Hermes 写入：前后比较主库及 sidecar 的
// 大小/mtime，不一致则重试，避免拿到撕裂的 WAL 快照。
async function copyStateDbSnapshotStable(dbPath, destPath) {
  for (let attempt = 0; attempt < 3; attempt += 1) {
    const before = await stateDbSignature(dbPath)
    await copyStateDbSnapshot(dbPath, destPath)
    const after = await stateDbSignature(dbPath)
    if (before === after) return
    await new Promise(resolve => setTimeout(resolve, 20 * (attempt + 1)))
  }
}

// 读取官方 Hermes state.db 的 sessions/messages 表，返回适配层可直接
// importSessions 的会话数组。源库只读：无 WAL/热日志直接 readOnly 打开；
// 有 WAL/热日志先复制 db/-wal/-shm/-journal 到临时目录再打开可写副本让
// SQLite 完成恢复，绝不修改原库。所有连接设置 busy_timeout，遇到锁/热日志
// 等瞬时错误会重试并回退到快照副本。
async function readStateDbSessions(dbPath, options = {}) {
  const result = { sessions: [], sessionsRead: 0, messages: 0, skipped: 0, error: null, available: false, permanent: false }
  if (!dbPath || !fs.existsSync(dbPath)) return result
  let DatabaseSync
  try {
    ;({ DatabaseSync } = require('node:sqlite'))
  } catch {
    result.error = '当前运行时缺少 node:sqlite，无法解析 state.db（会话文件仍已复制备份）'
    // 缺 node:sqlite 是永久性能力缺失，重试不会变好：调用方应记录标记避免
    // 每次启动都卡在「未迁移」状态。
    result.permanent = true
    return result
  }
  if (typeof DatabaseSync !== 'function') {
    result.error = '当前运行时不支持 node:sqlite，无法解析 state.db'
    result.permanent = true
    return result
  }
  const maxSessions = Math.max(1, Number(options.maxSessions) || 1000)
  const maxMessagesPerSession = Math.max(1, Number(options.maxMessagesPerSession) || 2000)
  const maxMessageChars = Math.max(1000, Number(options.maxMessageChars) || 200000)
  const maxTotalMessages = Math.max(1, Number(options.maxTotalMessages) || 30000)
  for (let attempt = 0; attempt < STATE_DB_READ_ATTEMPTS; attempt += 1) {
    // 每次尝试都从干净状态开始：上一次瞬时失败留下的 error/计数不能泄入
    // 本次成功的返回值（否则重试成功仍会报错、被判为迁移失败）。
    result.sessions = []
    result.sessionsRead = 0
    result.messages = 0
    result.skipped = 0
    result.error = null
    result.available = false
    result.permanent = false
    let tmpDir = null
    let db = null
    try {
      const walSize = await stateDbSidecarSize(dbPath, '-wal')
      const journalSize = await stateDbSidecarSize(dbPath, '-journal')
      // 有 WAL/热日志，或上次尝试失败（可能遇到锁/瞬时错误）时，复制完整
      // 快照并允许 SQLite 在副本上做恢复；源库始终只读。
      const needsSnapshot =
        attempt > 0 || (walSize !== null && walSize > 0) || (journalSize !== null && journalSize > 0)
      let openPath = dbPath
      let readOnly = true
      if (needsSnapshot) {
        tmpDir = await fsp.mkdtemp(path.join(os.tmpdir(), 'hermes-state-db-'))
        openPath = path.join(tmpDir, 'state.db')
        await copyStateDbSnapshotStable(dbPath, openPath)
        readOnly = false
      }
      db = new DatabaseSync(openPath, { readOnly })
      try { db.exec(`PRAGMA busy_timeout = ${STATE_DB_BUSY_TIMEOUT_MS}`) } catch { /* ignore */ }
      const tableNames = new Set(
        db.prepare("SELECT name FROM sqlite_master WHERE type = 'table'").all().map(row => String(row.name || ''))
      )
      if (!tableNames.has('sessions') || !tableNames.has('messages')) {
        result.error = 'state.db 缺少 sessions/messages 表'
        result.permanent = true
        return result
      }
      const columnsOf = table => new Set(db.prepare(`PRAGMA table_info(${table === 'sessions' ? 'sessions' : 'messages'})`).all().map(c => String(c.name)))
      const sessionCols = columnsOf('sessions')
      const messageCols = columnsOf('messages')
      const pick = (cols, names) => names.filter(name => cols.has(name))
      const wantedSessionCols = pick(sessionCols, [
        'id', 'title', 'model', 'cwd', 'started_at', 'last_activity_at', 'ended_at',
        'input_tokens', 'output_tokens', 'cache_read_tokens', 'reasoning_tokens', 'api_call_count', 'tool_call_count'
      ])
      if (!wantedSessionCols.includes('id')) {
        result.error = 'state.db 的 sessions 表缺少 id 列'
        result.permanent = true
        return result
      }
      const orderExpr = sessionCols.has('last_activity_at') ? 'COALESCE(last_activity_at, started_at)' : (sessionCols.has('started_at') ? 'started_at' : 'rowid')
      const sessionRows = db.prepare(`SELECT ${wantedSessionCols.map(c => `"${c}"`).join(', ')} FROM sessions ORDER BY ${orderExpr} DESC LIMIT ?`).all(maxSessions)
      const wantedMessageCols = pick(messageCols, ['id', 'session_id', 'role', 'content', 'reasoning_content', 'timestamp'])
      if (!wantedMessageCols.includes('session_id') || !wantedMessageCols.includes('role')) {
        result.error = 'state.db 的 messages 表缺少必要列'
        result.permanent = true
        return result
      }
      // 表/列校验全部通过后才标记 available（缺表/缺列不算可读）。
      result.available = true
      const orderMsg = messageCols.has('timestamp') ? (messageCols.has('id') ? 'timestamp DESC, id DESC' : 'timestamp DESC') : (messageCols.has('id') ? 'id DESC' : 'rowid DESC')
      const msgStmt = db.prepare(
        `SELECT ${wantedMessageCols.map(c => `"${c}"`).join(', ')} FROM messages WHERE session_id = ? AND role IN ('user','assistant','system','tool') ORDER BY ${orderMsg} LIMIT ?`
      )
      let totalMessages = 0
      for (const row of sessionRows) {
        result.sessionsRead += 1
        const id = String(row.id ?? '').trim()
        if (!id) { result.skipped += 1; continue }
        let rows = []
        try { rows = msgStmt.all(id, maxMessagesPerSession) } catch { rows = [] }
        rows.reverse()
        const messages = []
        for (const m of rows) {
          if (totalMessages >= maxTotalMessages) break
          const role = String(m.role || '')
          if (!['user', 'assistant', 'system', 'tool'].includes(role)) continue
          const content = safeMessageContent(m.content, m.reasoning_content, maxMessageChars)
          if (!content.trim()) continue
          const reasoning = typeof m.reasoning_content === 'string' && m.reasoning_content.trim()
            ? (m.reasoning_content.length > maxMessageChars ? `${m.reasoning_content.slice(0, maxMessageChars)}\n…（已截断）` : m.reasoning_content)
            : null
          messages.push({ role, content, ...(reasoning ? { reasoning_content: reasoning } : {}), timestamp: toSec(m.timestamp) })
          totalMessages += 1
          result.messages += 1
        }
        if (!messages.length) { result.skipped += 1; continue }
        const started = toSec(row.started_at) || messages[0].timestamp
        const lastActive = toSec(row.last_activity_at) || toSec(row.ended_at) || messages[messages.length - 1].timestamp || started
        result.sessions.push({
          id,
          title: typeof row.title === 'string' && row.title.trim() ? row.title.trim().slice(0, 200) : null,
          model: typeof row.model === 'string' && row.model.trim() ? row.model.trim() : null,
          cwd: typeof row.cwd === 'string' && row.cwd ? row.cwd : null,
          started_at: started,
          last_active: Math.max(lastActive, started),
          usage: {
            input: Number(row.input_tokens) > 0 ? Math.floor(Number(row.input_tokens)) : 0,
            output: Number(row.output_tokens) > 0 ? Math.floor(Number(row.output_tokens)) : 0,
            cached: Number(row.cache_read_tokens) > 0 ? Math.floor(Number(row.cache_read_tokens)) : 0,
            reasoning: Number(row.reasoning_tokens) > 0 ? Math.floor(Number(row.reasoning_tokens)) : 0,
            calls: Number(row.api_call_count) > 0 ? Math.floor(Number(row.api_call_count)) : 0
          },
          messages
        })
      }
      return result
    } catch (error) {
      try { db?.close?.() } catch { /* ignore */ }
      db = null
      if (tmpDir) { try { await fsp.rm(tmpDir, { recursive: true, force: true }) } catch { /* ignore */ } }
      tmpDir = null
      result.sessions = []
      result.sessionsRead = 0
      result.messages = 0
      result.skipped = 0
      result.available = false
      result.permanent = false
      result.error = `解析 state.db 失败：${error instanceof Error ? error.message : String(error)}`
      if (attempt < STATE_DB_READ_ATTEMPTS - 1) {
        await new Promise(resolve => setTimeout(resolve, 50 * (attempt + 1)))
        continue
      }
      return result
    } finally {
      try { db?.close?.() } catch { /* ignore */ }
      if (tmpDir) { try { await fsp.rm(tmpDir, { recursive: true, force: true }) } catch { /* ignore */ } }
    }
  }
  return result
}

module.exports = {
  candidateHermesHomes,
  detectHermesHomes,
  findHermesHome,
  migrateHermesData,
  readMigratedSessions,
  readMigratedConfig,
  readMigratedSkills,
  readMigratedMemory,
  readStateDbSessions,
  parseSimpleYaml
}

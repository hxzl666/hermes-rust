'use strict'
// v0.2.2 round4 复审修复：版本只认 package.json、hermesRoot 不展示假目录、
// exe 资源 resedit 纯 JS 盖章、fetchJson/install overlay 英文汉化、
// 网关保存文案改实（保存即生效）。
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const { test } = require('node:test')

const root = path.resolve(__dirname, '..')
const read = rel => fs.readFileSync(path.join(root, rel), 'utf8')
const pkg = JSON.parse(read('package.json'))
const main = read('electron/main.cjs')

test('resolveHermesVersion 只认 package.json 版本，不读旧安装', () => {
  assert.equal(pkg.version, '0.2.3')
  assert.equal(pkg.build.appId, 'com.victor.hermes-reformed')
  assert.equal(pkg.build.productName, 'Hermes Reformed')
  assert.equal(pkg.build.executableName, 'Hermes Reformed')
  const fn = main.match(/function resolveHermesVersion\(\) \{([\s\S]*?)\n\}/)
  assert.ok(fn, 'resolveHermesVersion 应存在')
  assert.match(fn[1], /app\.getVersion\(\)/)
  assert.doesNotMatch(fn[1], /__init__|hermes_cli|resolveUpdateRoot|readFileSync/)
})

test('hermesRoot 不存在时返回 null，关于页不展示假目录', () => {
  const fn = main.match(/function resolveUpdateRoot\(\) \{([\s\S]*?)\n\}/)
  assert.ok(fn)
  assert.match(fn[1], /isHermesSourceRoot/)
  assert.match(fn[1], /\|\| null/)
  assert.doesNotMatch(fn[1], /\|\| ACTIVE_HERMES_ROOT/)
  assert.match(read('src/global.d.ts'), /hermesRoot: string \| null/)
  assert.match(read('src/app/settings/about-settings.tsx'), /versionInfo\?\.hermesRoot \?/)
})

test('fetchJson 错误全中文', () => {
  const fn = main.slice(main.indexOf('function fetchJson'), main.indexOf('function mimeTypeForPath'))
  assert.doesNotMatch(fn, /Invalid JSON|Timed out connecting|statusMessage/)
  for (const text of ['后端地址无效', '后端请求失败（状态', '不是有效 JSON', '连接后端失败', '连接后端超时']) {
    assert.ok(fn.includes(text), `fetchJson 应含「${text}」`)
  }
  assert.ok(main.includes('ECONNREFUSED'), '网络错误码应有中文对照')
})

test('install overlay 无残留英文文案', () => {
  const overlay = read('src/components/desktop-install-overlay.tsx')
  for (const english of ["I've run it", '-- now:', 'Full transcript saved to', 'Error: ${', "line{state.log"]) {
    assert.ok(!overlay.includes(english), `overlay 不应含英文「${english}」`)
  }
  for (const chinese of ['我已运行，重试', '当前：', '完整记录保存在', '错误：']) {
    assert.ok(overlay.includes(chinese), `overlay 应含「${chinese}」`)
  }
})

test('网关保存文案与实况一致：保存即生效', () => {
  const gateway = read('src/app/settings/gateway-settings.tsx')
  assert.ok(!gateway.includes('下次生效'), '不应再写下次生效')
  assert.ok(!gateway.includes('下次启动时生效'))
  assert.ok(gateway.includes('保存（立即生效）'))
  // 实况依据：保存同步更新缓存、适配层每次请求现读配置。
  assert.match(main, /保存即生效/)
  assert.match(main, /connectionConfigCache = config/)
})

test('exe 盖章走 resedit 纯 JS，失败不吞错，图标兜底在', () => {
  assert.ok(pkg.devDependencies.resedit, 'resedit 应为直接 devDependency')
  assert.equal(pkg.devDependencies.rcedit, undefined, 'rcedit（需 wine）应移除')
  const stamp = read('scripts/set-exe-identity.cjs')
  assert.match(stamp, /require\('resedit'\)/)
  assert.doesNotMatch(stamp, /require\('rcedit'\)/)
  const afterPack = read('scripts/after-pack.cjs')
  assert.doesNotMatch(afterPack, /catch/, 'afterPack 不应吞盖章错误')
  assert.ok(
    pkg.build.extraResources.some(entry => entry.from === 'assets/icon.ico' && entry.to === 'icon.ico'),
    'extraResources 应保留 icon.ico 兜底'
  )
})

test('resedit 盖章实测：版本串+图标写入并可回读', t => {
  const fixture = path.join(root, 'node_modules', '7zip-bin', 'win', 'x64', '7za.exe')
  if (!fs.existsSync(fixture)) {
    t.skip('无 PE 样本（7za.exe 不存在）')
    return
  }
  const { stampExeBuffer, readExeIdentity } = require('../scripts/set-exe-identity.cjs')
  const before = readExeIdentity(fs.readFileSync(fixture))
  assert.notEqual(before.strings.ProductName, 'Hermes Reformed')
  const stamped = stampExeBuffer(fs.readFileSync(fixture), {
    iconBuffer: fs.readFileSync(path.join(root, 'assets', 'icon.ico')),
    version: pkg.version,
    productName: 'Hermes Reformed'
  })
  const after = readExeIdentity(stamped)
  assert.equal(after.strings.ProductName, 'Hermes Reformed')
  assert.equal(after.strings.FileDescription, 'Hermes Reformed')
  assert.equal(after.strings.FileVersion, '0.2.3')
  assert.equal(after.strings.ProductVersion, '0.2.3')
  assert.equal(after.strings.OriginalFilename, 'Hermes Reformed.exe')
  assert.equal(after.iconGroups.length, 1)
  assert.equal(after.iconGroups[0].iconCount, 5)
})

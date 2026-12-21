#!/usr/bin/env node
// set-exe-identity.cjs — 把 Hermes 图标 + 版本资源写进打包后的 Hermes.exe。
//
// 为什么不用 electron-builder 自带的编辑：package.json 里
// build.win.signAndEditExecutable=false 是承重设置——打开它会连带启用
// signtool 流程，在 Linux 上要 wine + winCodeSign 包，rcedit.exe 也跑不了，
// 结果就是 exe 保持原版 Electron 图标与 ProductName/FileDescription=Electron。
//
// 这里改用 resedit（纯 JS PE 资源编辑，Linux/macOS/Windows 都能跑，无 wine、
// 无签名、无证书）直接改资源：图标组、ProductName、FileDescription、
// CompanyName、LegalCopyright、LegalTrademarks、InternalName、
// OriginalFilename、FileVersion/ProductVersion（取 package.json 的 version）。
// ELECTRONASAR 完整性条目与 manifest 等其它资源原样保留。
//
// 入口：electron-builder afterPack（scripts/after-pack.cjs），每个 win 包都过。
// 也可单独跑：node scripts/set-exe-identity.cjs <path-to-Hermes.exe>
// 写盘前回读校验生成的新二进制，校验不过就抛错且不覆盖原文件；
// after-pack 不再吞错——盖章失败就让打包失败，绝不静默发 Electron 身份的包。

const path = require('node:path')
const fs = require('node:fs')

function parseVersionParts(version) {
  const parts = String(version || '')
    .split('.')
    .map(part => Number.parseInt(part, 10))
    .filter(part => Number.isFinite(part) && part >= 0)
  while (parts.length < 4) parts.push(0)
  return parts.slice(0, 4)
}

function loadResEdit() {
  // resedit 是 apps/desktop 的直接 devDependency，纯 JS，任意平台可跑。
  const mod = require('resedit')
  if (!mod || !mod.NtExecutable || !mod.Resource) {
    throw new Error('resedit 模块形状异常，无法编辑 exe 资源')
  }
  return mod
}

// 回读 exe 资源（校验/测试用）：版本字符串、图标组、asar 完整性条目是否在。
function readExeIdentity(buffer) {
  const ResEdit = loadResEdit()
  const exe = ResEdit.NtExecutable.from(buffer)
  const res = ResEdit.NtExecutableResource.from(exe)
  const viList = ResEdit.Resource.VersionInfo.fromEntries(res.entries)
  const strings = {}
  if (viList.length > 0) {
    for (const lang of viList[0].getAllLanguagesForStringValues()) {
      Object.assign(strings, viList[0].getStringValues(lang))
    }
  }
  const iconGroups = ResEdit.Resource.IconGroupEntry.fromEntries(res.entries).map(group => ({
    id: group.id,
    lang: group.lang,
    iconCount: group.icons.length
  }))
  const asarIntegrity = res.entries.find(entry => entry.type === 'INTEGRITY' && entry.id === 'ELECTRONASAR')
  return {
    strings,
    iconGroups,
    hasAsarIntegrity: Boolean(asarIntegrity),
    asarIntegrityBin: asarIntegrity ? Buffer.from(asarIntegrity.bin) : null
  }
}

// 在内存里盖章并返回新二进制 Buffer（不写盘），返回前先自校验。
function stampExeBuffer(buffer, { iconBuffer, version, productName = 'Hermes Reformed' }) {
  const ResEdit = loadResEdit()
  const before = readExeIdentity(buffer)
  const exe = ResEdit.NtExecutable.from(buffer)
  const res = ResEdit.NtExecutableResource.from(exe)

  // 图标：替换现有图标组（Electron 原版 id/lang），没有就建 id=1/lang=1033。
  const iconFile = ResEdit.Data.IconFile.from(iconBuffer)
  if (!iconFile.icons || iconFile.icons.length === 0) {
    throw new Error('icon.ico 里没有可用图标')
  }
  const existingGroups = ResEdit.Resource.IconGroupEntry.fromEntries(res.entries)
  const groupId = existingGroups.length > 0 ? existingGroups[0].id : 1
  const groupLang = existingGroups.length > 0 ? existingGroups[0].lang : 1033
  ResEdit.Resource.IconGroupEntry.replaceIconsForResource(
    res.entries,
    groupId,
    groupLang,
    iconFile.icons.map(item => item.data)
  )

  // 版本资源：每个已有语言都写同一套 Hermes 身份。
  const viList = ResEdit.Resource.VersionInfo.fromEntries(res.entries)
  if (viList.length !== 1) {
    throw new Error(`exe 版本资源异常（${viList.length} 份），拒绝盖章`)
  }
  const vi = viList[0]
  const [major, minor, patch, revision] = parseVersionParts(version)
  const languages = vi.getAllLanguagesForStringValues()
  const targets = languages.length > 0 ? languages : [{ lang: 1033, codepage: 1200 }]
  for (const target of targets) {
    vi.setFileVersion(major, minor, patch, revision, target.lang)
    vi.setProductVersion(major, minor, patch, revision, target.lang)
    vi.setStringValues(target, {
      ProductName: productName,
      FileDescription: productName,
      CompanyName: 'Nous Research',
      LegalCopyright: 'Copyright (c) 2026 Nous Research',
      LegalTrademarks: productName,
      InternalName: productName,
      OriginalFilename: `${productName}.exe`,
      FileVersion: String(version),
      ProductVersion: String(version)
    })
  }
  vi.outputToResourceEntries(res.entries)

  res.outputResource(exe)
  const stamped = Buffer.from(exe.generate())

  // 自校验：回读新二进制，身份不对就不许写盘。
  const check = readExeIdentity(stamped)
  const expected = {
    ProductName: productName,
    FileDescription: productName,
    FileVersion: String(version),
    ProductVersion: String(version)
  }
  for (const [key, value] of Object.entries(expected)) {
    if (check.strings[key] !== value) {
      throw new Error(`exe 资源回读校验失败：${key}=${check.strings[key]}，期望 ${value}`)
    }
  }
  if (check.iconGroups.length === 0 || check.iconGroups[0].iconCount !== iconFile.icons.length) {
    throw new Error('exe 图标回读校验失败：图标组与 icon.ico 不一致')
  }
  if (before.hasAsarIntegrity && !check.hasAsarIntegrity) {
    throw new Error('exe 资源回读校验失败：ELECTRONASAR 完整性条目丢失')
  }
  if (
    before.asarIntegrityBin &&
    (!check.asarIntegrityBin || !before.asarIntegrityBin.equals(check.asarIntegrityBin))
  ) {
    throw new Error('exe 资源回读校验失败：ELECTRONASAR 完整性条目被改动')
  }
  return stamped
}

async function stampExeIdentity(exe, desktopRoot = path.resolve(__dirname, '..')) {
  if (!exe || !fs.existsSync(exe)) {
    throw new Error(`目标 exe 不存在：${exe}`)
  }
  const icon = path.join(desktopRoot, 'assets', 'icon.ico')
  if (!fs.existsSync(icon)) {
    throw new Error(`图标不存在：${icon}`)
  }
  const pkg = JSON.parse(fs.readFileSync(path.join(desktopRoot, 'package.json'), 'utf8'))
  const version = String(pkg.version || '')
  const productName = String(pkg.build?.productName || pkg.productName || 'Hermes Reformed')
  if (!version) {
    throw new Error('package.json 缺 version，无法写 exe 版本资源')
  }

  console.log(`[set-exe-identity] 盖章 ${exe}（${productName} ${version}，resedit 纯 JS）`)
  const stamped = stampExeBuffer(fs.readFileSync(exe), {
    iconBuffer: fs.readFileSync(icon),
    version,
    productName
  })
  // 同目录临时文件 + rename，避免写一半损坏 exe。
  const tmp = `${exe}.stamp-tmp`
  fs.writeFileSync(tmp, stamped)
  fs.renameSync(tmp, exe)
  console.log('[set-exe-identity] 完成 — Hermes 图标 + 版本资源已写入并回读校验')
}

module.exports = { stampExeIdentity, stampExeBuffer, readExeIdentity, parseVersionParts }

if (require.main === module) {
  const exe = process.argv[2]
  if (!exe) {
    console.error('[set-exe-identity] 用法：set-exe-identity.cjs <exe 路径>')
    process.exit(2)
  }
  stampExeIdentity(exe).catch(err => {
    console.error(`[set-exe-identity] ${err.message}`)
    process.exit(1)
  })
}

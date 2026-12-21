/**
 * after-pack.cjs — electron-builder afterPack 钩子。
 *
 * 给打包好的 Windows Hermes.exe 盖 Hermes 图标 + 版本资源（resedit 纯 JS，
 * 见 set-exe-identity.cjs）。每个 win 包都过这里，避免 exe 静默变回原版
 * Electron 图标/名称（signAndEditExecutable=false 时 builder 不编辑资源，
 * Linux 上 rcedit.exe 又跑不了，这正是此前 ProductName=Electron 的根源）。
 *
 * 只对 win32 目标生效。盖章失败直接抛错让打包失败——宁可打包报错，
 * 也不发一个身份是 Electron 的包。extraResources 里的 icon.ico 仍保留，
 * 作为快捷方式/安装程序图标的兜底。
 */

const path = require('node:path')

const { stampExeIdentity } = require('./set-exe-identity.cjs')

exports.default = async function afterPack(context) {
  if (context.electronPlatformName !== 'win32') {
    return
  }

  const productName = context.packager?.appInfo?.productFilename || 'Hermes Reformed'
  const exe = path.join(context.appOutDir, `${productName}.exe`)
  const desktopRoot = path.resolve(__dirname, '..')

  await stampExeIdentity(exe, desktopRoot)
}

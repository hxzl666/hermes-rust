'use strict'

// 单实例锁逻辑（可单测）：必须在独立 userData 设置之后调用。
// 抢锁失败 -> quit 并返回 hasSingleInstanceLock=false，后续 whenReady 直接跳过；
// 抢锁成功 -> 注册 second-instance 监听，把已有窗口还原/显示并聚焦。
function acquireSingleInstance({ app, getMainWindow }) {
  const hasSingleInstanceLock = Boolean(app.requestSingleInstanceLock())
  if (!hasSingleInstanceLock) {
    app.quit()
    return { hasSingleInstanceLock: false, focusExistingWindow: () => false }
  }

  const focusExistingWindow = () => {
    const mainWindow = typeof getMainWindow === 'function' ? getMainWindow() : null
    if (!mainWindow) return false
    if (mainWindow.isMinimized()) mainWindow.restore()
    if (!mainWindow.isVisible()) mainWindow.show()
    mainWindow.focus()
    return true
  }

  app.on('second-instance', () => {
    focusExistingWindow()
  })

  return { hasSingleInstanceLock: true, focusExistingWindow }
}

module.exports = { acquireSingleInstance }

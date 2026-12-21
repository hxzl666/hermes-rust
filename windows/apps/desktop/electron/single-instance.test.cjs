'use strict'
const assert = require('node:assert/strict')
const { test } = require('node:test')
const { acquireSingleInstance } = require('./single-instance.cjs')

function fakeApp(lockGranted) {
  const listeners = {}
  const calls = []
  const app = {
    requestSingleInstanceLock: () => {
      calls.push('requestLock')
      return lockGranted
    },
    quit: () => calls.push('quit'),
    on: (event, fn) => {
      listeners[event] = fn
    }
  }
  return { app, listeners, calls }
}

function fakeWindow({ minimized = false, visible = true } = {}) {
  const calls = []
  let isMinimized = minimized
  let isVisible = visible
  return {
    calls,
    isMinimized: () => isMinimized,
    isVisible: () => isVisible,
    restore: () => {
      calls.push('restore')
      isMinimized = false
    },
    show: () => {
      calls.push('show')
      isVisible = true
    },
    focus: () => calls.push('focus')
  }
}

test('denied single-instance lock quits app and registers no second-instance handler', () => {
  const { app, listeners, calls } = fakeApp(false)
  const result = acquireSingleInstance({ app, getMainWindow: () => fakeWindow() })
  assert.equal(result.hasSingleInstanceLock, false)
  assert.deepEqual(calls, ['requestLock', 'quit'])
  assert.equal(listeners['second-instance'], undefined)
  assert.equal(result.focusExistingWindow(), false)
})

test('granted lock focuses hidden+minimized window on second-instance; no-op without window', () => {
  const { app, listeners, calls } = fakeApp(true)
  const window = fakeWindow({ minimized: true, visible: false })
  let current = null
  const result = acquireSingleInstance({ app, getMainWindow: () => current })
  assert.equal(result.hasSingleInstanceLock, true)
  assert.deepEqual(calls, ['requestLock'])
  assert.equal(typeof listeners['second-instance'], 'function')

  // 窗口尚未创建（启动早期收到 second-instance）：安全 no-op。
  assert.doesNotThrow(() => listeners['second-instance']())
  assert.equal(result.focusExistingWindow(), false)

  current = window
  listeners['second-instance']()
  assert.deepEqual(window.calls, ['restore', 'show', 'focus'])
  assert.equal(result.focusExistingWindow(), true)

  // 后续事件：窗口已可见且未最小化 -> 只 focus，不重复 restore/show。
  window.calls.length = 0
  listeners['second-instance']()
  assert.deepEqual(window.calls, ['focus'])
})

test('visible non-minimized window only receives focus', () => {
  const { app, listeners } = fakeApp(true)
  const window = fakeWindow({ minimized: false, visible: true })
  acquireSingleInstance({ app, getMainWindow: () => window })
  listeners['second-instance']()
  assert.deepEqual(window.calls, ['focus'])
})

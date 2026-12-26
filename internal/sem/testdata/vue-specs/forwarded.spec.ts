import { expect, it } from 'vitest'
import { createApp } from 'vue'
import { act } from 'react'
import { useDraft, createDraft, unused, hidden, unrelated } from './models'
import { rejectForwardedDraft as rejectDraft, rejectNamedForward, helper, dormantDraft, neverRegistered } from './subject'
import { mapRow, loopRow, namedRow, inactive, firstIIFE } from './iteration'

function withSetup(composable) {
  const app = createApp({ setup() { composable(); return () => null } })
  app.mount(document.createElement('div'))
}
function expectThrows(fn) { expect(fn).toThrow() }
function throughAct(cb) { act(cb) }
function throughLocalAct(cb) {
  function act(run) { run() }
  act(cb)
}
function nested(fn) {
  function execute() { fn() }
  execute()
}
function forward(fn) { nested(fn) }
function immediate(fn) { (() => fn())() }

function shadowed(fn) {
  function execute(fn) { fn() }
  execute(() => {})
}
function identity(fn) { return fn }
function inspect(fn) { expect(fn).toEqual(expect.any(Function)) }
function dormant(fn) { function neverCalled() { fn() } }
function passThrough(fn) { identity(fn) }
function cycle(fn, again) { if (again) cycle(fn, false) }

it('credits callbacks invoked by helpers', () => {
  withSetup(() => useDraft())
  expectThrows(() => rejectDraft())
  helper()
  throughAct(() => createDraft())
  throughLocalAct(() => mapRow())
  nested(() => loopRow())
  forward(() => namedRow())
  immediate(() => firstIIFE())
  expectThrows(rejectNamedForward)
})
it('does not credit mere references or shadowed parameters', () => {
  shadowed(() => unused())
  identity(() => hidden())
  inspect(() => unrelated())
  dormant(() => dormantDraft())
  passThrough(() => neverRegistered())
  cycle(() => inactive(), true)
})

import { act as fakeAct, createApp as fakeCreateApp, shadowAction, lateAction, registeredAction } from './ordinary-hooks'
import { secondIIFE, verifyLater } from './iteration'
function ordinaryAct(fn) { fakeAct(fn) }
function ordinaryApp(fn) {
  const app = fakeCreateApp({ setup() { fn() } })
  app.mount()
}
function unmounted(fn) { createApp({ setup() { fn() } }) }
function byCall(fn) { fn.call(null) }
function byApply(fn) { fn.apply(null, []) }
it('distinguishes Vue and act from ordinary imports', () => {
  ordinaryAct(() => shadowAction())
  ordinaryApp(() => lateAction())
  unmounted(() => registeredAction())
  byCall(() => secondIIFE())
  byApply(() => verifyLater())
})

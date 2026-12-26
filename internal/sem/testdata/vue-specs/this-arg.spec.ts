import { it } from 'vitest'
import { useDraft, createDraft, unused, hidden, unrelated } from './models'
import { helper, dormantDraft } from './subject'
import { submit } from './plain'
import { namedRow, mapRow, inactive } from './iteration'

it('uses functions as receivers without calling them', () => {
  setup.call(() => dormantDraft())
  setup.apply(() => unused())
  setup.apply(null, null, () => hidden())
  setup.apply(null, () => unrelated())
  function setup() {}
  ;(function () { helper() }).call(() => inactive())
  withSetup.call(/* receiver */ () => unused(), () => useDraft())
  withSetup.apply(() => unused(), [() => createDraft()])
  withSetup.bind(() => unused(), () => submit())()
})
function withSetup(cb) { cb() }

it('keeps callbacks of ordinary object methods', () => {
  const withSetup = { call(cb) { cb() }, apply(cb) { cb() } }
  withSetup.call(() => namedRow())
  withSetup.apply(() => mapRow())
})

import { lateAction, shadowAction, registeredAction, parameterAction, namedAction } from './ordinary-hooks'
import { loopRow, firstIIFE, secondIIFE, verifyLater, verifyArrow } from './iteration'
function discard(value) { return value }
function shadowed(cb) { { const cb = () => {}; cb() } }
function invokeSecond(data, run) { run() }
it('forwards only a called argument', () => {
  withSetup.call(null, (() => lateAction()))
  withSetup.apply(null, [(() => shadowAction())])
  withSetup.bind(null, (() => registeredAction()))()
  function check() { parameterAction() }
  withSetup.call(null, check)
  withSetup.apply(null, [namedAction])
  withSetup((loopRow))
  invokeSecond.call(null, unused, secondIIFE)
  invokeSecond.apply(null, [dormantDraft, verifyLater])
  discard.call(null, unused)
  discard.apply(null, [hidden])
  shadowed.call(null, dormantDraft)
  withSetup.call(inactive, () => {})
  withSetup.bind(null, unrelated)
})
it('direct bound callback', withSetup.bind(null, () => firstIIFE()))

it('credits only invoked inline arguments', () => {
  discard(() => dormantDraft())
  discard.call(null, function () { unused() })
  discard.apply(null, [() => hidden()])
  discard.bind(null, () => inactive())()
  shadowed(() => unrelated())
  ;(value => value)(() => dormantDraft())
  withSetup(() => invokeSecond(() => unused(), () => verifyArrow()))
})

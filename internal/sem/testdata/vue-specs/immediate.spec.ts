import { it } from 'vitest'
import { onMounted } from 'vue'
import { immediateDraft as useDraft, verifyArrow, verifyLater, inactive, mapRow, loopRow, namedRow, firstIIFE, secondIIFE } from './iteration'
import { submit } from './plain'
import { helper, dormantDraft } from './subject'
import { createDraft, unused, hidden, unrelated } from './models'
import { lateAction, namedAction } from './ordinary-hooks'
function named() { verifyArrow() }
function exercise() {
  (() => useDraft())()
  submit()
  ;(function () { createDraft() })()
  ;[1].forEach(named)
  ;[1].map(verifyLater)
  ;(() => helper()).call(null)
  ;(function () { hidden() }).apply(null, [])
  ;[].forEach(() => unused())
  ;[1].forEach(() => {}, () => inactive())
  ;(() => dormantDraft()).bind(null)
  ;(() => () => dormantDraft())()
  ;(() => it('nested test', () => unrelated()))()
  onMounted(() => (() => unused())())
}
it('exercises immediately invoked code', exercise)
function dormant() { (() => dormantDraft())() }

function withSetup(run) { run() }
const obj = {
  run: withSetup,
  bind(event, cb) { cb() },
  apply(event, cb) { cb() }
}
it('keeps ordinary callback arguments', () => {
  withSetup.call(null, () => mapRow())
  obj.run.call(obj, () => loopRow())
  Array.prototype.forEach.call([1], row => namedRow(row))
  obj.bind('ready', () => firstIIFE())
  obj.apply('ready', () => secondIIFE())
  withSetup.apply(null, [() => lateAction()])
  ;(run => run())(() => namedAction())
  dormantDraft.bind(null)
})

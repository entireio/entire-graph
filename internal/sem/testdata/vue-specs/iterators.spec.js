import { describe, it, test as check } from 'vitest'
import { eachRow, mapRow, loopRow, namedRow, firstIIFE, secondIIFE, inactive, verifyArrow, verifyLater } from './iteration'
const cases = [{name: 'draft'}]
describe('suite', () => {
  cases.forEach(c => it(c.name, () => eachRow(c)))
})
cases.map(c => check(c.name, () => mapRow(c)))
for (const c of cases) it(c.name, () => loopRow(c))
function registerRow(c) { it(c.name, () => namedRow(c)) }
cases.forEach(registerRow)
;(() => check('arrow', () => firstIIFE()))()
;(function () { it('function', () => secondIIFE()) })()
function dormant() { cases.forEach(c => it(c.name, () => inactive())) }
describe.skip('skipped', () => cases.map(c => check(c.name, () => inactive())))
setTimeout(() => it('timer', () => inactive()), 0)
;[].forEach(() => it('empty', () => inactive()))
cases.forEach(() => {}, () => it('thisArg', () => inactive()))
it('already testing', () => cases.map(c => it(c.name, () => inactive())))

import { dormantDraft, helper } from './subject'
import { useDraft } from './models'
it('distinguishes empty arrays from holes', () => {
  ;([]).forEach(dormantDraft)
  ;(([])).map(() => inactive())
  ;([,]).filter(dormantDraft)
  ;([/*,*/]).find(() => inactive())
  ;([]).findLastIndex(dormantDraft)
  ;([,]).find(verifyArrow)
  ;[,,].findIndex(() => verifyLater())
  ;([, /*hole*/]).findLast(() => helper())
  ;(([,])).findLastIndex(useDraft)
})

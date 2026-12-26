import { it } from 'vitest'
import { mapRow, namedRow, loopRow, firstIIFE, secondIIFE, verifyLater, inactive } from './iteration'
import { dormantDraft } from './subject'
const rows = [1, 2]
it('skips reducers without enough present elements', () => {
  ;[].reduce(dormantDraft, 0)
  ;[/*empty*/].reduceRight(() => inactive(), 0)
  ;[1].reduce(() => dormantDraft())
  ;([1, /*trailing*/]).reduceRight(inactive, /*no seed*/)
  ;[, /*hole*/, 1,,].reduce(dormantDraft)
  ;([, 1, ,]).reduceRight(() => inactive())
  ;[,,].reduce(() => inactive(), 0)
})
it('credits reducers that can run', () => {
  ;[1].reduce(mapRow, /*seed*/ undefined)
  ;([, 1,,]).reduceRight(() => namedRow(), 0)
  ;[1, , 2].reduce(() => loopRow())
  ;[1, /*second*/ 2].reduceRight(firstIIFE)
  ;[...rows].reduce(secondIIFE)
  ;[...rows].reduceRight(() => verifyLater())
})

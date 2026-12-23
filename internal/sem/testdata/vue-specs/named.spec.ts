import { describe, it, test as check } from 'vitest'
import { verifyRow, verifyLater, verifyArrow, inactive } from './iteration'
function checksDraft() { verifyRow() }
it('checks drafts', checksDraft)
describe('active', () => {
  check.only('later', after)
  function after() { verifyLater() }
  const checksDraft = () => { [1].forEach(() => verifyArrow()) }
  it('arrow', checksDraft)
})
function ignored() { inactive() }
function dormant() { it('not registered', ignored) }
it.skip('not registered', ignored)
describe.skip('skipped', () => it('ignored', ignored))
{
  const it = (label, cb) => {}
  it('shadowed', ignored)
}
{
  const checksDraft = () => inactive()
}

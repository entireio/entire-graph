import { it, expect as verify, assert as ensure } from 'vitest'
import { assertedDraft as rejectDraft, dormantDraft, helper } from './subject'
import { createDraft, useDraft, hidden, unused, unrelated } from './models'
import { submit } from './plain'

function checkInvalid() {
  expect(
    /* subject */ rejectDraft
  ).toThrow()
}
it('rejects invalid drafts', checkInvalid)
it('ordinary sibling', () => createDraft())
it('executes matchers', () => {
  verify(useDraft).not.toThrowError()
  verify.soft(hidden).toThrowErrorMatchingInlineSnapshot()
  ensure.doesNotThrow(submit)
  ensure.throws(validate)
  function validate() { helper() }
})
it('inspects references', () => {
  expect(dormantDraft).toBeDefined()
  expect(dormantDraft).not.toHaveBeenCalled()
  expect(unused).toThrow
  ensure.equal(unused, unrelated)
  verify(hidden).toThrow(unused)
})
it('respects lexical scope', () => {
  expect(unrelated).toThrow()
  function expect(fn) { return { toThrow() {} } }
  const unused = () => {}
  verify(unused).toThrow()
})
function unregistered() { expect(dormantDraft).toThrow() }
it.skip('disabled', unregistered)

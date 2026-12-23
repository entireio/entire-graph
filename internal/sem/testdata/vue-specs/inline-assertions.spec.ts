import { it, expect as verify, assert as ensure } from 'vitest'
import { useDraft, createDraft, unused, hidden, unrelated } from './models'
import { helper, dormantDraft } from './subject'
import { submit } from './plain'

it('inspects functions as values', () => {
  expect(() => useDraft()).toBeDefined()
  verify.soft(function () { dormantDraft() }).not.toHaveBeenCalled()
  verify(1).toEqual(() => unused())
  ensure.equal(() => hidden(), 0)
  expect(() => unrelated()).toThrow
  expect(() => createDraft()).toThrow(() => dormantDraft())
})
it('invokes only the appropriate arguments', async () => {
  verify.soft(/* subject */ () => helper()).not.toThrow()
  ensure.doesNotThrow(function () { submit() })
  await verify.poll(() => hidden()).toBeDefined()
  verify(1).toSatisfy(() => unrelated())
})
it('shadows expect', () => {
  expect(() => unused()).toThrow()
  function expect(fn) { return { toThrow() {} } }
})

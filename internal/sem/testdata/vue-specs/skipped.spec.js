import { describe as group } from 'vitest'
import { useDraft, unused, hidden, unrelated, createDraft } from './models'

describe.skip('disabled', () => {
  it('never runs', () => hidden())
  describe('nested', () => {
    test.only('still disabled', () => unused())
  })
})
group.skip('aliased', () => it('never runs', () => unrelated()))
xdescribe('disabled shorthand', () => it('never runs', () => createDraft()))
describe('active sibling', () => it('runs', () => useDraft()))

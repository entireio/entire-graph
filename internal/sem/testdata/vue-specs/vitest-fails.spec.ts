import { it, test as check, describe } from 'vitest'
import { rejectDraft, dormantDraft } from './subject'
import { useDraft, createDraft, hidden, unrelated, unused } from './models'
import { submit } from './plain'

function checkInvalid() { rejectDraft() }
it.fails('invalid draft', checkInvalid)
it('ordinary sibling', () => useDraft())
check.concurrent.fails.for([1])('row %i', async row => createDraft(row))
check('literal options', { fails: true, skip: false }, () => submit())

function skipped() { dormantDraft() }
it.skip.fails('skipped', skipped)
it.fails.skip('also skipped', skipped)
it.todo('unfinished', skipped)
check('disabled', { fails: true, skip: true }, () => unrelated())
it('todo', { todo: true }, () => unused())
describe.skip('disabled suite', () => it.fails('never', () => hidden()))
function dormant() { check.fails('unregistered', skipped) }
{
  const it = { fails: () => {} }
  it.fails('shadowed', skipped)
}

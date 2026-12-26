import { test, it as check, fit, fdescribe } from '@jest/globals'
import { rejectTitle, dormantDraft } from './subject'
import { useDraft, createDraft, hidden, unrelated } from './models'

function checkInvalid() { rejectTitle() }
test.failing('invalid title', checkInvalid)
test('ordinary sibling', () => useDraft())
check.only.failing.each([1, 2])('row %i', row => createDraft(row))
fdescribe('focused', () => fit('title', () => hidden()))

function skipped() { dormantDraft() }
test.skip.failing('skipped', skipped)
check.skip.failing.each([1])('disabled row %i', skipped)
test.unknown.failing('unknown modifier', () => unrelated())

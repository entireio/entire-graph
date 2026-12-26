import { it as check, describe, test } from '@jest/globals'
import { test as foreign, parameterDraft, dormantDraft } from './subject'
import { useDraft, createDraft, unrelated, unused, hidden } from './models'
import { submit } from './plain'

function checkDraft(row) { parameterDraft(row) }
test.each([1, 2])('draft %s', /* named */ checkDraft)
check('ordinary sibling', () => useDraft())
describe.each([1])('group %s', () => {
  check.only.each([1])('inline %s', row => createDraft(row))
  test.concurrent.each([1])('async %s', async row => submit(row))
})
test.each`item
${1}`('tagged $item', () => unrelated())

function skipped() { dormantDraft() }
test.skip.each([1])('skipped %s', skipped)
check.each([])('empty', skipped)
describe.skip.each([1])('skipped suite', () => test.each([1])('row', skipped))
function dormant() { check.each([1])('unused', () => unused()) }
foreign.each([1])('ordinary import', skipped)
{
  const test = { each: rows => () => {} }
  test.each([1])('shadowed framework', skipped)
}
{
  const checkDraft = () => hidden()
  check.skip.each([1])('shadowed callback', checkDraft)
}

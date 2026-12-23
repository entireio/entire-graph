import { describe as group, test as check } from 'vitest'
import { default as run, helper, isBreached, neverRegistered } from './subject'
import { hidden, unused, unrelated, useDraft, createDraft } from './models'
import { registeredAction, namedAction, parameterAction } from './ordinary-hooks'
function registerUnused() {
  it('not registered', () => run())
  group('inactive child', () => check('also unused', () => neverRegistered()))
}
const ignored = () => it('shadowed', () => hidden())
beforeEach(() => check('not a test registration', () => unused()))
function registerActive() { check('registered helper', () => helper()) }
const viaArrow = () => registerActive()
group.only('live suite', () => {
  const ignored = () => {}
  ignored()
  viaArrow()
  test('active sibling', () => registeredAction())
  function dormant() { it('unused nested declaration', () => unrelated()) }
})
{
  const group = (label, cb) => {}
  group('shadowed suite', () => it('unregistered', () => isBreached()))
}
suite('nested', () => describe('active', () => it.only('registered', () => useDraft())))
test('a test body is not a suite', () => it('never registered', () => createDraft()))
group.each([1, 2])('row %d', () => it('parameterized suite', () => parameterAction()))
function registerNamed() { check('registered by name', () => namedAction()) }
describe('named registration', registerNamed)
group.skip.each([1])('skipped', () => it('unused row', () => unused()))

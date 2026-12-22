import { it } from 'vitest'
import { onMounted } from 'vue'
import { useDraft, createDraft, hidden, unrelated, unused } from './models'
import { submit as saveDraft } from './plain'
import { prepareDraft, validateDraft, dormantDraft } from './subject'

function makeDraft() { useDraft() }
it('saves', () => { makeDraft(); saveDraft() })

function outer(n) { if (n) inner(n - 1) }
const inner = n => { prepareDraft(); outer(n) }
function runChecks() {
  expect(() => outer(1)).not.toThrow()
  verify()
  function verify() { validateDraft() }
}
it('runs helpers', runChecks)

function shadowed() { hidden() }
function dormant() { dormantDraft() }
function deferred() { unrelated() }
function registerAgain() { it('nested', () => unused()) }
it('respects scope and deferred callbacks', () => {
  const shadowed = () => createDraft()
  shadowed()
  onMounted(() => deferred())
  registerAgain()
})

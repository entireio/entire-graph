import { useDraft as createDraft } from './priority'
import { useDraft as ambiguousDraft } from './barrel'

it('chooses a direct export before conflicting star exports', () => {
  createDraft()
  ambiguousDraft()
})

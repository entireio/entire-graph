import publish, * as api from './renamed'
import * as ambiguous from './barrel'

test('resolves namespace members through re-exports', () => {
  api.invoke()
  api.modify()
  ambiguous.useDraft()
})

import { onMounted, onUnmounted, onScopeDispose } from 'vue'
import { useDraft, hidden as load, unused, unrelated } from './models'

it('registers hooks in a setup helper', ({ withSetup }) => {
  withSetup(() => {
    useDraft()
    onMounted(() => load())
    onUnmounted(() => unused())
    onScopeDispose(() => unrelated())
  })
})

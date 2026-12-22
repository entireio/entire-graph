import { onMounted as mounted } from 'vue-demi'
import { watch as observe, onScopeDispose } from '@vue/reactivity'
import { onBeforeMount, $on } from '#imports'
import { onMounted as localMount, watch, lateAction, shadowAction } from './ordinary-hooks'
import { useDraft, createDraft, unused, hidden, unrelated, useSettings } from './models'
import { helper, test as validate } from './subject'

it('registers deferred callbacks and invokes ordinary helpers', () => {
  mounted(() => hidden())
  observe(() => useDraft(), () => unused())
  onScopeDispose(() => unrelated())
  onBeforeMount(() => validate())
  $on('ready', () => useSettings())
  localMount(() => createDraft())
  watch(null, () => helper())
})

test('a later local declaration shadows an imported lifecycle hook', () => {
  mounted(() => lateAction())
  function mounted(cb) { cb() }
  const onBeforeMount = cb => cb()
  onBeforeMount(() => shadowAction())
})

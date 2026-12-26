import { onMounted as mounted, onUnmounted, ref, watch, watchEffect } from 'vue'
import { useDraft, createDraft, unused, hidden, unrelated } from './models'
import { helper, test as validate } from './subject'
import { submit } from './plain'

it('registers listeners without firing them', () => {
  const wrapper = { vm: { $on() {} } }
  const value = ref(0)
  wrapper.vm.$on('save', () => hidden())
  window.addEventListener('change', () => unrelated())
  watch(() => useDraft(), () => unused())
  onUnmounted(() => helper())
  mounted(() => validate())
  watchEffect(() => createDraft())
  watch(value, () => submit(), { immediate: true })
})

const onMounted = cb => cb()
it('runs ordinary helpers with lifecycle names', () => {
  onMounted(() => hidden())
  mounted(() => unrelated())
  function mounted(cb) { cb() }
})

import { defineStore } from 'pinia'
import { computed } from 'vue'

export const useAccount = defineStore('account', {
  getters: {
    ready: state => state.token !== null,
    label() { return 'account' }
  },
  actions: {
    reset() { this.token = null }
  }
})

export const useQueue = defineStore('queue', () => {
  const ready = computed(() => true)
  function reset() {}
  function privateHelper() {}
  return { reset, ready }
})

export const useVariant = defineStore('variant', () => {
  function primary() {}
  function secondary() {}
  if (Math.random()) {
    return { send: primary }
  }
  return { send: secondary }
})

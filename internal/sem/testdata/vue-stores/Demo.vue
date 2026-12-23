<script setup lang="ts">
import { useAccount as accountFactory, useQueue } from './stores'
import { storeToRefs } from 'pinia'
import { useDrag } from './drag'
const account = accountFactory()
const { reset: clearQueue } = useQueue()
const { ready: queueReady } = storeToRefs(useQueue())
const { ready: signedIn, reset: clearAccount } = account
const { begin: grab } = useDrag()

function returned() {
  const drag = useDrag()
  drag.cancel()
  const { finish: stop } = drag
  stop()
}
function direct() {
  account.reset()
  return account.ready && account.label
}
function destructured() {
  clearQueue()
  clearAccount()
  grab()
  return signedIn && queueReady.value
}
function shadows(account, clearQueue, grab, signedIn) {
  account.reset()
  clearQueue()
  grab()
  return signedIn
}
function local() {
  const account = useQueue()
  account.reset()
  account.privateHelper()
}
function dynamic(key) {
  account[key]()
  const { [key]: mystery } = useQueue()
  mystery()
  const { internal } = useDrag()
  internal()
}
function blocked(accountFactory) {
  const other = accountFactory()
  other.reset()
}
function lookalike() {
  const unrelated = { reset() {} }
  unrelated.reset()
  // account.reset()
  return 'clearQueue()'
}
</script>
<template><div /></template>

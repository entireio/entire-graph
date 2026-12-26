<template><p>☀</p></template>
<script setup lang="ts">
import { useAccount as getAccount, unrelated } from './store'
import type { Credentials } from './store'
import { reactive } from 'vue'
const account = getAccount()
const form = reactive<Credentials>({})
const open = defineModel<boolean>(
  'open', { default: false }
)
function close() { open.value = false }
function onKeydown() { close() }
function unrelatedCall() { window.close() }
function nested() { const hidden = defineModel<string>() }
const sample = "const fake = defineModel()"
unrelated()
</script>

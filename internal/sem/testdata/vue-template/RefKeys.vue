<template>
  <Panel ref="panel" />
  <Dialog ref="dialog" />
  <Panel ref="dynamic" />
  <Panel ref="computed" />
</template>
<script setup lang="ts">
import { useTemplateRef } from 'vue'
import Panel from './Panel.vue'
import Dialog from './Dialog.vue'

const panel = useTemplateRef('dialog')
const reverse = useTemplateRef<InstanceType<typeof Panel>>(/* ref */ "panel")
const alias = useTemplateRef(`dialog`)
const dialog = useTemplateRef('missing')
const dynamic = useTemplateRef(key)
const computed = useTemplateRef(`${key}`)

function aliased() { panel.value?.openPanel() }
function reversed() { reverse.value.openPanel() }
function literal() { alias.value.openPanel() }
function missingKey() { dialog.value.openPanel() }
function dynamicKey() { dynamic.value.openPanel() }
function computedKey() { computed.value.openPanel() }
function shadow(panel) { panel.value.openPanel() }
</script>

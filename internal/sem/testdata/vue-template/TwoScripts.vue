<template>
  <Badge />
  <Unused />
  <Child />
  <button @click="hidden" />
  <button @click="visible" />
  <Panel ref="privatePanel" />
  <Dialog ref="active" />
</template>
<script>
import { ref } from 'vue'
import Badge from './Unused.vue'
import Unused from './Unused.vue'
const privatePanel = ref(null)
function hidden() { privatePanel.value.openPanel() }
function outsideSetup() { active.value.openPanel() }
export default { name: 'TwoScripts' }
</script>
<script lang="js" setup>
import Child from './Child.vue'
import Panel from './Panel.vue'
import Dialog from './Dialog.vue'
const active = ref(null)
function visible() { active.value.openPanel() }
</script>

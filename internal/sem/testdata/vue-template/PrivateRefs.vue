<template>
  <Panel ref="panel" />
  <Panel ref="privateLocal" />
  <Panel ref="moduleKey" />
</template>
<script>
import { ref, useTemplateRef } from 'vue'
import Panel from './Panel.vue'
const panel = ref(null)
const invalid = useTemplateRef('moduleKey')
function privateOpen() { panel.value?.openPanel() }
function invalidOpen() { invalid.value?.openPanel() }
const helper = { setup() { return { panel } } }
export default {
  components: { Panel },
  setup() {
    const privateLocal = ref(null)
    privateLocal.value.openPanel()
    return { privateOpen }
  }
}
</script>

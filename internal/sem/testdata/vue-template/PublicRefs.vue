<template>
  <Panel ref="panel" />
  <Panel ref="box" />
  <Dialog ref="renamed" />
  <Dialog ref="localBox" />
  <Panel ref="literalKey" />
  <Panel ref="shadowed" />
  <Panel ref="masked" />
  <Panel ref="leftPanel" />
  <Dialog ref="rightDialog" />
</template>
<script>
import { ref, shallowRef, useTemplateRef } from 'vue'
import Panel from './Panel.vue'
import Dialog from './Dialog.vue'
const panel = ref(null)
const renamed = shallowRef(null)
const shadowed = ref(null)
const masked = ref(null)
function returnedOpen() { panel.value?.openPanel() }
function publicAlias() { renamed.value?.openPanel() }
function maskedOpen() { masked.value.openPanel() }
function shadowedOpen() { shadowed.value?.openPanel() }
export default {
  components: { Panel, Dialog },
  setup() {
    const local = ref(null)
    const shared = ref(null)
    const shadowed = other()
    const { alias: masked } = other()
    const direct = useTemplateRef('literalKey')
    function localOpen() { local.value.openPanel() }
    function explicitOpen() { direct.value?.openPanel() }
    function ambiguousOpen() { shared.value?.openPanel() }
    return {
      panel, box: renamed, localBox: local, shadowed, masked,
      leftPanel: shared, rightDialog: shared,
      localOpen, explicitOpen, returnedOpen, publicAlias, ambiguousOpen
    }
  }
}
</script>

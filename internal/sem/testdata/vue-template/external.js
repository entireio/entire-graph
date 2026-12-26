import { ref } from 'vue'
import Panel from './Panel.vue'
import Badge from './Child.vue'
import Unused from './Unused.vue'

const helper = { components: { Panel: Unused, Unused } }
const dialog = ref(null)
function privateExternal() {}
function externalOpen() {
  dialog.value?.openPanel()
}
function externalShadow(dialog) {
  dialog.value.openPanel()
}
export default {
  components: { Panel },
  setup() {
    return { dialog, externalOpen, externalShadow }
  }
}

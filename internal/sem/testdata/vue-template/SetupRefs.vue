<template>
  <Panel ref="formRef"/>
  <Badge/>
  <Unused/>
</template>
<script>
import { defineComponent, ref } from 'vue'
import Panel from './Panel.vue'
import Badge from './Child.vue'
import Unused from './Unused.vue'

export default defineComponent({
  components: { Panel },
  setup() {
    const formRef = ref(null)
    formRef.value.openPanel()
    items.forEach(formRef => formRef.value.hiddenPanel())
    if (other) {
      const formRef = ref(other)
      formRef.value.hiddenPanel()
    }
    return { formRef }
  }
})
</script>

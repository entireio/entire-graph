<template>
  <Child /><Wrong /><Nested />
  <Badge />
  <real-card />
  <Lazy />
</template>
<script>
import Child from './Child.vue'
import Panel from './Panel.vue'
const helper = { components: { Child, Badge: Child, Lazy: () => import('./Unused.vue') } }
const sibling = defineComponent({ components: { Wrong: Child } })
export default defineComponent(/* options */ {
  components: { 'real-card': Panel, Lazy: () => import(/* chunk */ './Dialog.vue') },
  data() { return { components: { Nested: Child } } }
})
</script>

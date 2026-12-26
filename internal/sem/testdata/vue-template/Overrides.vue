<template>
  <Child />
  <renamed-child />
</template>
<script>
import Child from './Child.vue'
import Other from './Registered.vue'
export default { components: { Child: Other, RenamedChild: Child } }
</script>

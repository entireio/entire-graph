<template>
  <Child />
  <Public />
  <Phantom />
  <Badge />
</template>
<script setup>
import Child from './Child.vue'
import Other from './Panel.vue'
import LocalBadge from './Dialog.vue'
const helper = { components: { Child: Other, Phantom: () => import('./Unused.vue') } }
defineOptions({ components: { Child: Other, Public: Other, Badge: LocalBadge } })
</script>

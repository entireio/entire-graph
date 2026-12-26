<template>
  <Badge />
  <Popup />
  <Child />
</template>
<script setup>
import Child from './Child.vue'
import A from './Panel.vue'
import B from './Dialog.vue'
const Badge = enabled ? A : B
const { target: Popup } = props
</script>

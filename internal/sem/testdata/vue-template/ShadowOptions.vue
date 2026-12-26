<template>
  <Badge />
  <button @click="save" />
  <Popup />
</template>
<script>
import Local from './Panel.vue'
export default { components: { Badge: Local }, methods: { save() {} } }
</script>
<script setup>
const { Badge, save } = props
function helper() { const Popup = null }
</script>

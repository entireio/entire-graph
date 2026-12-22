<template>
  <Child @click.native="handleNative"
         v-on:keyup.once.native="$emit('forwarded')"
         @native.once="handleCustom" />
</template>
<script setup>
import Child from './Child.vue'
function handleNative() {}
function handleCustom() {}
</script>

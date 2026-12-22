<script setup>
import { defineAsyncComponent } from 'vue'
const Widget = defineAsyncComponent(() => import('./Child.vue'))
</script>
<template><Widget/></template>

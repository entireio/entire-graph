<script setup lang="ts">
import { defineAsyncComponent } from 'vue'
import {
  fetchOne as load
} from '@/api'
const LazyDialog = defineAsyncComponent(() => import(/* webpackChunkName: "dialog" */ '@/Dialog.vue'))
function open(id: string) {
  return load(id)
}
</script>
<template><LazyDialog /></template>

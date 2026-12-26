<template>
  <div title="<Unused />" :value="'<Unused />'">
    <!-- <Unused @fake="phantom"/> -->
    {{ '<Unused />' }}
    <template #default>
      <ChildCard
        v-on:save.once="handleSave" />
      <child-card @open="$emit('forwarded')" />
      <badge />
      <Shared @changed="onChange($event)" />
      <Missing @closed="onClose" />
      <button @click="emit('pressed')"></button>
      <svg><path /></svg>
    </template>
    <LocalCard/><LocalCard/><LocalCard/><LocalCard/>
    <LocalCard/><LocalCard/><LocalCard/><LocalCard/><LocalCard/>
  </div>
</template>
<script setup>
import ChildCard from './Child.vue'
import Unused from './Unused.vue'
const emit = defineEmits(['pressed'])
function LocalCard() { return null }
LocalCard()
function handleSave() {}
function onChange() {}
function onClose() {}
function phantom() {}
const fake = "<Unused @oops='phantom' />"
</script>

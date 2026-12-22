<template>
  <Child v-slot="{ save }">
    <button @click="save"/>
    <template #actions="{ submit: saveAs }">
      <button @click="saveAs()" />
      <button @click="submit" />
    </template>
    <button @click="save()" />
    <button @click="saveAs" />
  </Child>
</template>
<script setup>
import Child from './Child.vue'
function save() {}
function saveAs() {}
function submit() {}
</script>

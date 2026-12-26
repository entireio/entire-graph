<template>
  <Child @submit="save => save()" />
  <button @click="({ action: commit }, reset) => { commit(); reset(); finish() }" />
  <button @click="items.forEach(remove => remove())" />
  <button @click="items.map(choose => choose()); choose()" />
  <button @click="items.forEach(function (undo) { undo() })" />
  <button @click="event => { const format = event.fn; format() }" />
  <button @click="publish => this.publish(publish)" />
  <button @click="(message: string) => send(message)" />
  <input :value="items.map(save => save())" />
  <button @click="log(&quot;save()&quot;)" />
  <button @click="s&#x61;ve =&gt; save()" />
  <button v-for="s&#97;ve in items" @click="save()" />
  <button @click="$emit(&apos;decoded&apos;)" />
  <input :value="show&lpar;&#34;remove()&#x22;&rpar;" />
  <button @click="$emit('edge:&#0;:&#128;:&#x110000;:&#xD800;:&amp;quot;')" />
</template>
<script setup lang="ts">
import Child from './Child.vue'
function save() {}
function commit() {}
function reset() {}
function finish() {}
function remove() {}
function choose() {}
function undo() {}
function format() {}
function publish() {}
function send() {}
function log() {}
function show() {}
</script>

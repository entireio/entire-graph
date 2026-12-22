<template>
  <li v-for="save in items">
    <button @click="save()" />
    <span v-for="(save, index) in rows" @click="index">
      <button @click="save" />
    </span>
    <button @click="save()" />
  </li>
  <Child @pick="choose" v-for="({ pick: choose }, key, index) of rows" :key="key()" />
  <button @click="choose" />
  <input v-for="reset in rows" @input="reset">
  <button @click="reset()" />
  <button v-for="load in load()" @click="load"/>
</template>
<script setup>
import Child from './Child.vue'
function save() {}
function index() {}
function choose() {}
function key() {}
function reset() {}
function load() {}
</script>

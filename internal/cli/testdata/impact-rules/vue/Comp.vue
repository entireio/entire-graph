<script setup lang="ts">
import { LIMIT } from './values';

function pick() { return 1; }
</script>

<template>
  <div :LIMIT="pick()" LIMIT="2">{{ pick() }}</div>
</template>

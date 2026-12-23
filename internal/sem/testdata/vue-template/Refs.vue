<template>
  <Panel ref="formRef" />
  <Child ref="form-ref" />
  <Child ref="formref" />
</template>
<script setup>
import Panel from './Panel.vue'
import Child from './Child.vue'
import { ref } from 'vue'
const formRef = ref(null)
function open() {
  formRef.value.openPanel()
}
function wrong() {
  FORMREF.value.openPanel()
}
function parameter(formRef) {
  formRef.value.openPanel()
}
function destructured({ form: formRef }) {
  formRef.value?.openPanel()
}
function local() {
  const formRef = other()
  formRef.value.openPanel()
}
function nested() {
  items.forEach(formRef => formRef.value.openPanel())
}
function unrelated() {
  another.formRef.value.openPanel()
  // formRef.value.openPanel()
}
function restored() {
  if (other) {
    const formRef = other()
    formRef.value.openPanel()
  }
  formRef.value?.openPanel()
}
</script>

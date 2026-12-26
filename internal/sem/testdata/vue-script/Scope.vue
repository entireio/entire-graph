<script setup lang="ts">
import { useAccount as account } from './store'
import { ref, shallowRef, shallowReactive, computed } from 'vue'
interface PrivateState { value: string }
const state = ref<PrivateState>()
const copy = shallowRef<PrivateState>()
shallowReactive<PrivateState>({})
computed<PrivateState>(() => state.value)
function helper() { function account() {} }
account()
</script>

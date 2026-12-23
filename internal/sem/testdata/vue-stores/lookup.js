import store from './root'
export function lookup(id) {
  return store.getters['agents/agentName'](id)
}

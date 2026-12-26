const getters = {
  agentName: state => id => state.agents[id].name
}
export default { namespaced: true, getters }

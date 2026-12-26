function load() { return 'private' }
function store() { return 'also private' }
export { fetchRemote as request, store } from './bridge'

function load() { return 'local' }
function store() { return 'also local' }
export { load as fetchRemote, store } from './loader'
export function own() { return load() }
export { read as fromStar } from './star'
function read() { return 'private' }

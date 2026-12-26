import { post as get } from './api'
import { fetch as load } from './barrel'
export function registerAlias() { get('/alias', () => true) }
export function throughBarrel() { return load() }

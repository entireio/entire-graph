import { fetchRemote, store, fromStar } from './bridge'
import { request, store as save } from './another'
export function direct() { fetchRemote() }
export function same() { store() }
export async function via() { await request() }
export function renamed() { save() }
export function wildcard() { fromStar() }

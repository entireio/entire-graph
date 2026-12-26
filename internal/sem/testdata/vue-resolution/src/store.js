import {
  fetchOne as byId,
  fetchAll,
  shadowed,
  unused
} from '@/api'
import { get, post } from './http'

const state = () => ({ rows: [] })
export const actions = {
  fetchOne(id) {
    return byId(id)
  },
  fetchAll() {
    return fetchAll()
  },
  shadowed(shadowed) {
    return shadowed()
  },
  unused() {
    return true
  },
  update(state, rows) {
    state.rows = rows
  }
}

export function hydrate() { return state() }
export function list() { return get('/list') }
export function save(row) { return post('/save', row) }
export function handle(req, res) { res.end() }
export function register(app) {
  app.get('/health', handle)
  get('/client'); app.post('/server', () => true)
}

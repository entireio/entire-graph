import { read } from "../storage/db"
export function label() { return String(read()) }

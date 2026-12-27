import { read } from "../storage/db"
import { label } from "../storage_public/label"
export const display = () => label() + read()

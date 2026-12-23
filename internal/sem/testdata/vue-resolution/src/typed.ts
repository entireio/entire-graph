export async function put<T>(url: string): Promise<T> {
  return await fetch(url)
}
export const patch = (u: string) => fetch(u)

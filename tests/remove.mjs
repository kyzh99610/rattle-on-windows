import fs from 'node:fs'

/** Deletes a test's folder. Windows refuses that for the moment in which the last program in there ends. */
export async function remove(folder) {
  for (let left = 30; ; left--) {
    try { return fs.rmSync(folder, {recursive: true, force: true}) } catch (error) { if (!left) throw error }
    await new Promise(done => setTimeout(done, 100))
  }
}

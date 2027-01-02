// Runs the C programs in tests/c on Linux and on Windows, and compares what they print and how they end.
//
//   node programs.mjs record FOLDER    on Linux, with the programs in FOLDER, built as static programs with musl
//   node programs.mjs compare FOLDER [PATH OF rattle-win.exe]    on Windows, with the same folder
//
// SOURCES is another folder than c, such as shared. WITHIN is where they run. ONLY names some of the programs, and TIMES runs each more often, which finds what depends on timing.
import {spawn} from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import {remove} from './remove.mjs'

const [what, folder, loader = 'target/release/rattle-win.exe'] = process.argv.slice(2)
const names = process.env.ONLY?.split(' ') ?? fs.readdirSync(new URL(process.env.SOURCES ?? 'c', import.meta.url)).map(f => path.parse(f).name).filter(f => fs.existsSync(path.join(folder, f))).sort()
const times = Number(process.env.TIMES ?? 1), limit = Number(process.env.SECONDS ?? 30) * 1000

function run(name) {
  const cwd = fs.mkdtempSync(path.join(process.env.WITHIN ?? os.tmpdir(), 'programs-')), program = path.resolve(folder, name)
  const [exe, args] = what === 'record' ? [program, []] : [path.resolve(loader), [program]]
  return new Promise(done => {
    const child = spawn(exe, args, {cwd, stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true}), out = [], errors = []
    let hangs = false
    // One that it started may still run and have these open, and then nobody would say that they're closed.
    const timer = setTimeout(() => { hangs = true; child.kill('SIGKILL'); child.stdout.destroy(); child.stderr.destroy() }, limit)
    child.stdout.on('data', d => out.push(d))
    child.stderr.on('data', d => errors.push(d))
    child.on('close', async (code, signal) => {
      clearTimeout(timer)
      // It can't be deleted while one of them runs in there.
      await remove(cwd).catch(error => { if (!hangs) throw error })
      // A shell says it this way, too.
      const end = hangs ? 'hangs' : `ends with ${code ?? 128 + os.constants.signals[signal]}`
      done({text: Buffer.concat(out).toString('utf8') + end + '\n', errors: Buffer.concat(errors).toString('utf8')})
    })
  })
}

let wrong = 0
const jobs = names.flatMap(name => Array.from({length: times}, () => name)), failures = Object.fromEntries(names.map(name => [name, 0]))
await Promise.all(Array.from({length: Number(process.env.AT_ONCE ?? 4)}, async () => {
  for (let name; name = jobs.shift();) {
    const {text, errors} = await run(name), file = path.join(folder, name + '.txt')
    if (what === 'record') { fs.writeFileSync(file, text); console.log(`${name}: ${text.split('\n').length - 1} lines`); continue }
    const [a, b] = [fs.readFileSync(file, 'utf8'), text].map(t => t.split('\n')), at = a.findIndex((line, n) => line !== b[n])
    if (at < 0) continue
    wrong++
    if (failures[name]++ < 3) console.log(`${name}, line ${at + 1}\n  Linux:   ${a[at]}\n  Windows: ${b[at]}\n${errors.slice(0, 600)}`)
  }
}))
if (what !== 'record') {
  for (const name of names) console.log(`${name}: ${times - failures[name]} of ${times} the same`)
  process.exit(wrong ? 1 : 0)
}

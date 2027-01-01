// Makes random system calls on Linux and on Windows, and compares every answer.
//
//   gcc -O1 -static-pie -fPIE -nostdlib -ffreestanding -fno-stack-protector -mno-red-zone -o random_calls random_calls.c
//   node random_calls.mjs record FOLDER    on Linux, with that program in FOLDER
//   node random_calls.mjs compare FOLDER [PATH OF rattle-win.exe]    on Windows, with the same folder
//
// Each letter is a kind of calls: f files and folders, p pipes and waiting, m memory, l locks and files in memory,
// g signals, s sockets. Sockets are left out by default, as their answers depend on timing even on Linux.
import {spawn} from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'

const [what, folder, loader = 'target/release/rattle-win.exe'] = process.argv.slice(2), program = path.resolve(folder, 'random_calls')
const kinds = (process.env.KINDS ?? 'f p m l g fp fpmlg').split(' '), [from, to] = (process.env.SEEDS ?? '1-40').split('-').map(Number), steps = process.env.STEPS ?? '200'
const jobs = kinds.flatMap(kind => Array.from({length: to - from + 1}, (_, n) => [kind, from + n]))

function run([kind, seed]) {
  const cwd = fs.mkdtempSync(path.join(os.tmpdir(), 'calls-')), args = [String(seed), steps, kind]
  const [exe, all] = what === 'record' ? [program, args] : [path.resolve(loader), [program, ...args]]
  return new Promise(done => {
    const child = spawn(exe, all, {cwd, stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true}), out = [], errors = []
    const timer = setTimeout(() => child.kill(), 20000)
    child.stdout.on('data', d => out.push(d))
    child.stderr.on('data', d => errors.push(d))
    child.on('close', code => {
      clearTimeout(timer)
      fs.rmSync(cwd, {recursive: true, force: true, maxRetries: 5})
      done(Buffer.concat(out).toString('latin1') + (code === 0 ? '' : `ended with ${code}: ${Buffer.concat(errors)}\n`))
    })
  })
}

let same = 0, answers = 0, next = 0
await Promise.all(Array.from({length: os.cpus().length}, async () => {
  while (next < jobs.length) {
    const job = jobs[next++], here = await run(job), file = path.join(folder, job.join('-') + '.txt')
    if (what === 'record') { fs.writeFileSync(file, here); continue }
    const [a, b] = [fs.readFileSync(file, 'latin1'), here].map(text => text.split('\n')), at = a.findIndex((line, n) => line !== b[n])
    answers += at < 0 ? a.length - 1 : at
    if (at < 0 && a.length === b.length) same++
    else console.log(`${job.join(' ')}, call ${at}\n  Linux:   ${a[at]}\n  Windows: ${b[at]}`)
  }
}))
if (what === 'record') console.log(`${jobs.length} sequences recorded`)
else {
  console.log(`${same} of ${jobs.length} sequences are the same, with ${answers} answers`)
  process.exitCode = same === jobs.length ? 0 : 1
}

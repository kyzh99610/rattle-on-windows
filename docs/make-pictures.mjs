// Makes the pictures of the repository's front page.
//   node make-pictures.mjs OUT [drawings]    with `drawings`, not those that need Edge
import { writeFileSync, mkdirSync, existsSync, rmSync } from 'node:fs'
import { execFileSync } from 'node:child_process'
import { pathToFileURL } from 'node:url'
import { resolve } from 'node:path'
const out = resolve(process.argv[2]); mkdirSync(out, { recursive: true })
const edge = 'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe'
const LIME = '#C5F04F', INK = '#0F1A14'

// A check mark whose long arm is a rattle: [x, y] is the corner, in units of a 128 square.
function mark(color, { waves = false } = {}) {
  const corner = [50, 92], tip = [101, 30]
  const dx = tip[0] - corner[0], dy = tip[1] - corner[1], length = Math.hypot(dx, dy), angle = Math.atan2(dy, dx) * 180 / Math.PI
  const n = 6, gap = 2.1, parts = []
  let at = 15.5
  const sizes = [...Array(n)].map((_, i) => 12.2 - i * 0.8), sum = sizes.reduce((a, b) => a + b) + gap * (n - 1)
  const scale = (length - 12) / sum
  for (let i = 0; i < n; i++) {
    const l = sizes[i] * scale, w = 24.5 - i * 2.3
    parts.push(`<rect x="${at.toFixed(2)}" y="${(-w / 2).toFixed(2)}" width="${l.toFixed(2)}" height="${w.toFixed(2)}" rx="${(Math.min(l, w) * 0.46).toFixed(2)}"/>`)
    at += l + gap * scale
  }
  const arcs = waves ? `<g fill="none" stroke="${color}" stroke-width="3.2" stroke-linecap="round" opacity=".75"><path d="M${at - 30} -19 q12 -5 24 -1"/><path d="M${at - 30} 19 q12 5 24 1"/><path d="M${at - 24} -28 q11 -5 22 -1" opacity=".55"/><path d="M${at - 24} 28 q11 5 22 1" opacity=".55"/></g>` : ''
  return `<path d="M24 66 C32 70 39 78 44 88 Q48 95 53.5 88 L55 86" fill="none" stroke="${color}" stroke-width="15" stroke-linecap="round" stroke-linejoin="round"/>` +
    `<g transform="translate(${corner[0]} ${corner[1]}) rotate(${angle.toFixed(2)})" fill="${color}">${parts.join('')}${arcs}</g>`
}
writeFileSync(`${out}/logo.svg`, `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 128 128" width="128" height="128"><rect width="128" height="128" rx="28" fill="${INK}"/>${mark(LIME)}</svg>\n`)

// `demo` is the same program twice, and `shell` a session in Alpine's shell. All output is real, and only shortened.
const esc = s => s.replace(/&/g, '&amp;').replace(/</g, '&lt;')
const text = {
  en: { ok: 'The program keeps its promises', bad: 'Change one character, and it is refused', shell: 'Alpine Linux and its packages, without WSL' },
  zh: { ok: '程序守住了承诺', bad: '改一个字符，就编译不过', shell: '不用 WSL，也有 Alpine Linux 和它的软件包' },
}
const themes = {
  dark: { bg: '#0F1A14', side: '#14221A', line: '#2A3F33', text: '#DDE8DF', dim: '#93A99A', good: LIME, bad: '#FF9273', mark: '#4A2A1F' },
  light: { bg: '#FAFCF8', side: '#EFF5EC', line: '#CCD9CD', text: '#1A2A20', dim: '#5A6E61', good: '#1F7338', bad: '#B23A1B', mark: '#FBDCD1' },
}
for (const [lang, words] of Object.entries(text)) for (const [theme, c] of Object.entries(themes)) {
  const W = 880, lh = 22, mono = `ui-monospace, 'Cascadia Mono', Consolas, 'SF Mono', Menlo, 'DejaVu Sans Mono', monospace`
  const code = sign => ['fn larger(a: u64, b: u64) -> u64', '    ensures { a ≤ result }', '    ensures { b ≤ result }', '{', `    if a ${sign} b { b } else { a }`, '}']
  const plain = (l, color = c.text) => [l, color]
  const pictures = { demo: [
    { title: words.ok, color: c.good, sign: '<', lines: [['> rattle-win run hello', c.dim], ['hello is proved, after 1.9 s', c.text], ['the finished program is verified, after 4.5 s', c.text], ['23', c.good]] },
    { title: words.bad, color: c.bad, sign: '>', lines: [['> rattle-win run hello', c.dim], ["error: `larger` has goals that its tactic doesn't prove", c.bad], ['  goal returns, line 7 : ⟦a ≤ result⟧ …', c.text], ['  … the goal does not follow.', c.text], ['  … at `known.args.a` = `1`, `known.if-a-b.value` = `0`, …', c.text], ['rattle-win: hello was refused, in the step `theorem`', c.bad]] },
  ], shell: [
    { title: words.shell, color: c.good, code: [plain('> rattle-win alpine', c.dim), plain('$ cat /etc/alpine-release'), plain('$ apk add -q python3'), plain("$ python3 -c 'print(sum(range(1001)))'"), plain('$ cmd.exe /c ver | tail -n 1'), plain('$ where.exe cmd.exe | tr A-Z a-z')],
      lines: [plain(''), plain('3.25.1', c.good), plain(''), plain('500500', c.good), plain('Microsoft Windows [Version 10.0.26300.10253]', c.good), plain('c:\\windows\\system32\\cmd.exe', c.good)] },
  ] }
  for (const [name, cards] of Object.entries(pictures)) {
  const [H, split] = name === 'demo' ? [214, 348] : [214, 400]
  let s = '', y = 0
  cards.forEach((card, k) => {
    s += `<g transform="translate(0.5 ${y + 0.5})"><rect width="${W - 1}" height="${H}" rx="12" fill="${c.bg}" stroke="${c.line}"/>`
    s += `<path d="M${split} 0 V${H}" stroke="${c.line}"/>`
    s += `<text x="20" y="31" class="t" fill="${card.color}">${esc(card.title)}</text><path d="M0 48 H${W - 1}" stroke="${c.line}"/>`
    card.code?.forEach(([l, color], i) => { s += `<text x="20" y="${78 + i * lh}" fill="${color}" xml:space="preserve">${esc(l)}</text>` })
    if (card.sign) code(card.sign).forEach((l, i) => {
      if (k === 1 && i === 4) s += `<rect x="1" y="${62 + i * lh}" width="${split - 1.5}" height="${lh}" fill="${c.mark}"/><text x="20" y="${78 + i * lh}" fill="${c.text}" xml:space="preserve">    if a <tspan fill="${c.bad}" font-weight="700">&gt;</tspan> b { b } else { a }</text>`
      else s += `<text x="20" y="${78 + i * lh}" fill="${i === 1 || i === 2 ? card.color === c.bad ? c.text : c.good : c.text}" xml:space="preserve">${esc(l)}</text>`
    })
    card.lines.forEach(([l, color], i) => { s += `<text x="${split + 20}" y="${78 + i * lh}" fill="${color}" xml:space="preserve">${esc(l)}</text>` })
    s += '</g>'
    y += H + 14
  })
  writeFileSync(`${out}/${name}-${theme}${lang === 'zh' ? '-zh' : ''}.svg`, `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${W} ${y - 13}" width="${W}" height="${y - 13}" font-family="${mono}" font-size="13.5">
<style>.t{font:600 15px 'Segoe UI',system-ui,-apple-system,'PingFang SC','Microsoft YaHei',sans-serif}</style>
${s}</svg>\n`)
  }
}

// Banner and preview card, as pictures so that the lettering is the same everywhere.
const page = (w, h, body) => `<!doctype html><meta charset=utf-8><style>*{margin:0;box-sizing:border-box}body{width:${w}px;height:${h}px;overflow:hidden;background:${INK};color:#F3F8EF;font-family:Bahnschrift,'Microsoft YaHei UI',sans-serif;position:relative}
.scales{position:absolute;inset:0}</style>${body}`
// A diamondback's pattern, fading out towards the lettering.
const scales = (w, h) => { let d = ''; const a = 64, b = 44
  for (let r = -1; r * b < h + b; r++) for (let q = -1; q * a * 2 < w + a; q++) { const x = q * a * 2 + (r % 2 ? a : 0), y = r * b; d += `M${x} ${y - b + 7}L${x + a - 10} ${y}L${x} ${y + b - 7}L${x - a + 10} ${y}Z` }
  return `<svg class=scales width=${w} height=${h}><defs><linearGradient id=f><stop offset=.38 stop-color=#fff stop-opacity=0 /><stop offset=1 stop-color=#fff /></linearGradient><mask id=m><rect width=${w} height=${h} fill=url(#f) /></mask></defs><path d="${d}" fill=#17271D mask=url(#m) /></svg>` }
const big = (size, css) => `<svg viewBox="0 0 128 128" width=${size} height=${size} style="position:absolute;${css}">${mark(LIME, { waves: true })}</svg>`
const line = { en: ['Programs that carry their own proof.', 'No WSL, no Docker, no virtual machine.'], zh: ['让程序自带证明。', '不用 WSL，不用 Docker，也不用虚拟机。'] }
const shots = []
for (const [lang, [one, two]] of Object.entries(line)) shots.push([`banner${lang === 'zh' ? '-zh' : ''}`, 1280, 340, scales(1280, 340) + big(330, 'right:50px;top:0') +
  `<div style="position:absolute;left:64px;top:0;height:340px;display:flex;flex-direction:column;justify-content:center"><div style="font-size:84px;font-weight:600;letter-spacing:-1px;line-height:1">Rattle on Windows</div><div style="font-size:33px;line-height:1.42;margin-top:26px;color:${LIME}">${one}</div><div style="font-size:33px;line-height:1.42;color:#B9CBBE">${two}</div></div>`])
shots.push(['social-preview', 1280, 640, scales(1280, 640) + big(500, 'right:30px;top:60px') +
  `<div style="position:absolute;left:72px;top:0;height:640px;display:flex;flex-direction:column;justify-content:center"><div style="font-size:112px;font-weight:600;letter-spacing:-1.5px;line-height:1">Rattle<br>on Windows</div><div style="font-size:40px;line-height:1.4;margin-top:36px;color:${LIME}">${line.en[0]}</div><div style="font-size:34px;line-height:1.5;margin-top:10px;color:#B9CBBE">在 Windows 上写自带证明的程序，不用 WSL</div></div>`])
if (process.argv[3] !== 'drawings') for (const [name, w, h, body] of shots) {
  const html = `${out}/../${name}.html`; writeFileSync(html, page(w, h, body))
  const png = `${out}/${name}.png`; rmSync(png, { force: true })
  execFileSync(edge, ['--headless=new', '--disable-gpu', '--hide-scrollbars', '--no-first-run', `--user-data-dir=${resolve(out, '../edge-' + name)}`, `--force-device-scale-factor=${name.startsWith('banner') ? 2 : 1}`, `--window-size=${w},${h}`, `--screenshot=${png}`, pathToFileURL(html).href], { stdio: 'ignore' })
  // Edge comes back before the picture is there.
  for (let i = 0; i < 100 && !existsSync(png); i++) Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 100)
}

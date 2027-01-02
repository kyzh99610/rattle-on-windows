// Says what is in a WAV file that rattle-win wrote because of RATTLE_WIN_SOUND: how long it is, and how loud and how high the sound is from one second to another.
//   node heard.mjs FILE FROM TO [FROM TO]...
import fs from 'node:fs'

const [file, ...times] = process.argv.slice(2), bytes = fs.readFileSync(file)
const channels = bytes.readUInt16LE(22), rate = bytes.readUInt32LE(24), frames = Math.floor((bytes.length - 44) / 4 / channels)
const at = (frame, channel) => bytes.readFloatLE(44 + 4 * (frame * channels + channel))
console.log(`${channels} channels, ${rate} Hz, ${(frames / rate).toFixed(1)} s`)
for (let i = 0; i < times.length; i += 2) {
  const [from, to] = [times[i], times[i + 1]].map(t => Math.min(Math.round(t * rate), frames))
  for (let c = 0; c < channels; c++) {
    let loudest = 0, rises = []
    for (let n = from; n < to; n++) {
      loudest = Math.max(loudest, Math.abs(at(n, c)))
      if (n > from && at(n - 1, c) < 0 && at(n, c) >= 0) rises.push(n)
    }
    const height = rises.length > 2 ? (rises.length - 1) * rate / (rises.at(-1) - rises[0]) : 0
    console.log(`channel ${c} from ${times[i]} to ${times[i + 1]}: ${loudest.toFixed(3)} loud, ${height.toFixed(0)} Hz`)
  }
}

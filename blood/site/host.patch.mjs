// Changes the browser files of Blood 0.0.25 for the demo, 2026-12-28. Stops if a place is not found.
import fs from 'node:fs'
const out = process.argv[2]
function change(file, pairs) {
  let s = fs.readFileSync(`${out}/${file}`, 'utf8').replaceAll('\r\n', '\n')
  for (const [from, to] of pairs) {
    if (s.split(from).length !== 2) throw Error(`${file}: expected one place for: ${from}`)
    s = s.replace(from, () => to)
  }
  fs.writeFileSync(`${out}/${file}`, s)
}
const MONO = `"Cascadia Mono",ui-monospace,"SF Mono",Menlo,Consolas,"DejaVu Sans Mono",monospace`
change('render.js', [
  [`[FACE.regular]: '400 {s}px system-ui,sans-serif'`, `[FACE.regular]: '400 {s}px ${MONO}'`],
  [`[FACE.medium]: '500 {s}px system-ui,sans-serif'`, `[FACE.medium]: '500 {s}px ${MONO}'`],
  [`[FACE.tabularMono]: '400 {s}px ui-monospace,SFMono-Regular,Menlo,monospace'`, `[FACE.tabularMono]: '400 {s}px ${MONO}'`],
])
change('window.js', [
  [`    input: makePlane(1, null),\n`, `    input: makePlane(1, null),\n    known: makePlane(1, e.read_demo_known),\n`],
  [`    get dead() { return dead },\n`, `    get dead() { return dead },
    room(advance, width, height) { guard(() => e.set_demo_room(handle, advance, width, height)) },
    state() { return guard(() => e.read_demo_state(handle) >>> 0) },
    known() {
      return guard(() => {
        const size = e.read_demo_known(handle, 0, 0) >>> 0
        const n = pull(planes.known, size)
        return n ? decoder.decode(viewBytes(planes.known, n).slice()) : ''
      })
    },
`],
])
change('host.js', [
  // Blood keeps these keys in a text field from the program.
  [`      if (e.key === 'Tab') {\n        setClass('pointer-focus', false)\n        if (wasPointer) send(ev.key, 0, 0)\n      }\n      return\n`,
   `      const hotkey = { ArrowUp: 2, ArrowDown: 3, PageUp: 6, PageDown: 7 }[e.key]
      if (e.key === 'Enter') { e.preventDefault(); if (!e.repeat) send(ev.key, 0, 13); return }
      if (hotkey) { e.preventDefault(); send(EV.hotkey, 0, hotkey); return }
      if (e.key === 'Tab') {
        if (!e.shiftKey && access.dataset.offer === '1') { e.preventDefault(); send(EV.hotkey, 0, 1); return }
        setClass('pointer-focus', false)
        if (wasPointer) send(ev.key, 0, 0)
      }
      return\n`],
  [`    if (e.defaultPrevented || e.metaKey || e.altKey || e.ctrlKey || e.isComposing) return\n    const wasPointer`,
   `    const control = e.ctrlKey && !e.metaKey && !e.altKey && !e.shiftKey && isEditableTarget(e.target)
    const selected = control && e.target.selectionStart !== e.target.selectionEnd
    if (control && (e.key === 'l' || (e.key === 'c' && !selected))) { e.preventDefault(); send(EV.hotkey, 0, e.key === 'l' ? 4 : 5); return }
    if (e.defaultPrevented || e.metaKey || e.altKey || e.ctrlKey || e.isComposing) return\n    const wasPointer`],
  [`load('surface.wasm')`, `load(new URL('surface.wasm', import.meta.url))`],
  [`  runtimeReady = true\n\n`, `  runtimeReady = true
  ink.font = '400 100px ${MONO.replaceAll("'", '')}'
  const advance = ink.measureText('0'.repeat(50)).width / 5000\n\n`],
  [`    send(ev.resize, 0, Math.round(width * 16)`, `    ui.room(advance, width, height)\n    send(ev.resize, 0, Math.round(width * 16)`],
  // The wheel moves the terminal only while its prompt has the focus and rows are left.
  [`      if (dispatchScroll(readPoint(e), sx, sy)) e.preventDefault()\n`,
   `      if (sy === 0 || !lastFrame || !isTextTarget(document.activeElement) || !access.contains(document.activeElement)) return
      const before = frameDigest(lastFrame)
      const after = send(EV.hotkey, 0, sy > 0 ? 6 : 7)
      if (after && frameDigest(after) !== before) e.preventDefault()\n`],
  [`      sync(frame, type === ev.down)\n`, `      const state = ui.state()
      access.dataset.offer = String(state & 1)
      sync(frame, type === ev.down)
      const line = access.querySelector('input')
      if (line) line.placeholder = line.getAttribute('aria-label')
      opts.onState?.(state >>> 1, ui)\n`],
  [`if (typeof document !== 'undefined' && document.getElementById('surface')) {\n  start().catch(fail)\n}\n`, ``],
])

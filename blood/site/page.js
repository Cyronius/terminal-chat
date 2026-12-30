// Starts the demo when it is near the window, 2026-12-28. The page works without this file.
const $ = id => document.getElementById(id)

let shown = -1
function onState(revision, ui) {
  if (revision === shown) return
  shown = revision
  const known = $('known'), before = known.textContent, now = ui.known()
  // Adds only the new part, so that a screen reader does not read all of it again.
  if (before && now.startsWith(before)) known.append(now.slice(before.length))
  else known.textContent = now
  known.scrollTop = known.scrollHeight
}

async function run() {
  try {
    const { start } = await import('./demo/host.js')
    await start({ onState })
    $('story').remove()
    $('surface').addEventListener('click', e => { if (e.pointerType === 'mouse') $('surface').querySelector('input')?.focus() })
  } catch (e) {
    console.error(e)
    $('error').textContent = 'The demo did not start in this browser. This is an example of a session.'
    $('error').hidden = false
  }
}

new IntersectionObserver((seen, watch) => {
  if (!seen.some(s => s.isIntersecting)) return
  watch.disconnect()
  run()
}, { rootMargin: '400px' }).observe($('surface'))

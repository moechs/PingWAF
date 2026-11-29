import { chromium } from 'playwright'

const EDGE = 'http://127.0.0.1:18080/'
const failures = []
const check = (ok, label, detail = '') => {
  console.log(`${ok ? 'PASS' : 'FAIL'} ${label}${detail ? ` — ${detail}` : ''}`)
  if (!ok) failures.push(label)
}

// The page refuses clients it can identify as automated (`navigator.webdriver`),
// so the smoke check drives a browser that does not advertise the automation
// flag — the same shape a normal visitor has.
const browser = await chromium.launch({
  channel: 'chrome',
  // A headed window reports the ordinary Chrome User-Agent; headless Chrome
  // says `HeadlessChrome`, which the edge's browser-integrity check rejects.
  headless: false,
  ignoreDefaultArgs: ['--enable-automation'],
  args: ['--disable-blink-features=AutomationControlled'],
})
const context = await browser.newContext()
await context.addInitScript(() => {
  Object.defineProperty(navigator, 'webdriver', { get: () => false })
})
const page = await context.newPage()
const responses = []
page.on('response', (r) => responses.push({ status: r.status(), url: r.url() }))

const challenge = await page.goto(EDGE, { waitUntil: 'domcontentloaded' })
const html = await challenge.text()
const difficulty = html.match(/difficulty: (\d+)/)?.[1]
check(challenge.status() === 503, 'challenge page is 503', `status=${challenge.status()}`)
check(
  challenge.headers()['x-pingwaf-mitigated'] === 'challenge',
  'challenge page carries x-pingwaf-mitigated: challenge',
  challenge.headers()['x-pingwaf-mitigated'],
)
check(difficulty === '12', 'page states the configured difficulty', `difficulty=${difficulty}`)

// The page solves the proof of work in the browser and POSTs it; it then
// redirects to the original URL, which now has a clearance cookie.
await page.waitForFunction(
  () => document.body && document.body.innerText.includes('hello from origin'),
  null,
  { timeout: 120_000 },
)
check(true, 'browser solved the challenge and reached the origin')

const verify = responses.find((r) => r.url.includes('/_pingwaf/challenge/verify'))
check(verify?.status === 200, 'verify endpoint answered 200', `status=${verify?.status}`)

const cookies = await context.cookies(EDGE)
const clearance = cookies.find((c) => c.name === '__pingwaf_clearance')
check(Boolean(clearance), 'clearance cookie was stored')
check(clearance?.httpOnly === true, 'clearance cookie is HttpOnly')

const again = await page.goto(EDGE, { waitUntil: 'domcontentloaded' })
const againBody = await again.text()
check(again.status() === 200, 'a cleared visitor is not challenged again', `status=${again.status()}`)
check(againBody.includes('hello from origin'), 'the cleared visitor reaches the origin')

await browser.close()
console.log(failures.length === 0 ? 'SMOKE PASS' : `SMOKE FAIL: ${failures.join(', ')}`)
process.exit(failures.length === 0 ? 0 : 1)

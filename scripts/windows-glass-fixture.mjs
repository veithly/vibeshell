// Internal companion to check-windows-native-glass.ps1; never target the app.
import assert from 'node:assert/strict';
const [mode, value] = process.argv.slice(2);
assert(['background', 'theme'].includes(mode), 'Expected background or theme');
const pages = await fetch('http://127.0.0.1:9225/json/list').then(r => r.json());
const suffix = '/src/test/windows-glass-smoke.html' + (mode === 'background' ? '?backdrop' : '');
const page = pages.find(p => p.url.endsWith(suffix));
assert(page, 'The isolated glass fixture is not running');
const expressions = {
  red: "rgb(240, 0, 0)", blue: "rgb(0, 40, 240)",
  edge: "linear-gradient(90deg, rgb(240,0,0) 400px, rgb(0,40,240) 400px)",
};
assert(mode === 'background' ? value === 'restore' || value in expressions : ['light', 'dark'].includes(value));
const expression = mode === 'background' ? `(() => {
  const surface = document.querySelector('#root > div');
  if (!window.__QA_original_background) window.__QA_original_background = surface.style.cssText;
  if (${JSON.stringify(value)} === 'restore') surface.style.cssText = window.__QA_original_background;
  else surface.style.background = ${JSON.stringify(expressions[value] ?? '')};
  return surface.style.background;
})()` : `(() => {
  if(document.documentElement.dataset.appearance !== ${JSON.stringify(value)}) document.querySelector('header button').click();
  return document.documentElement.dataset.appearance;
})()`;
const socket = new WebSocket(page.webSocketDebuggerUrl);
const timer = setTimeout(() => { socket.close(); process.exitCode = 1; }, 10000);
socket.addEventListener('open', () => socket.send(JSON.stringify({ id: 1, method: 'Runtime.evaluate', params: { expression, returnByValue: true } })));
socket.addEventListener('error', () => { clearTimeout(timer); process.exitCode = 1; });
socket.addEventListener('message', ({ data }) => {
  const result = JSON.parse(data);
  if (result.id !== 1) return;
  if (result.error || result.result?.exceptionDetails) { console.error(result); process.exitCode = 1; }
  else console.log(result.result.result.value);
  clearTimeout(timer); socket.close();
});

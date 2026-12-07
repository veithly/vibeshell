// Run only against the isolated windows_glass_smoke example. The compositor
// can return success but still render an opaque policy fallback; API/DOM
// assertions here are NOT a substitute for the desktop visual check.
import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';

const pages = await fetch('http://127.0.0.1:9225/json/list').then(response => response.json());
const page = pages.find(page => page.url.endsWith('/src/test/windows-glass-smoke.html'));
assert(page, 'isolated smoke-test WebView must be running');
const socket = new WebSocket(page.webSocketDebuggerUrl);
await new Promise((resolve, reject) => { socket.addEventListener('open', resolve, { once: true }); socket.addEventListener('error', reject, { once: true }); });
let id = 0;
const pending = new Map();
socket.addEventListener('message', ({ data }) => {
  const result = JSON.parse(data); const request = pending.get(result.id);
  if (!request) return;
  pending.delete(result.id); clearTimeout(request.timer);
  if (result.error) request.reject(new Error(JSON.stringify(result.error))); else request.resolve(result.result);
});
function send(method, params = {}) {
  return new Promise((resolve, reject) => {
    const next = ++id;
    const timer = setTimeout(() => { pending.delete(next); reject(new Error(`Timed out: ${method}`)); }, 10000);
    pending.set(next, { resolve, reject, timer }); socket.send(JSON.stringify({ id: next, method, params }));
  });
}
async function evaluate(expression) {
  const result = await send('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true });
  if (result.exceptionDetails) throw new Error(JSON.stringify(result.exceptionDetails));
  return result.result.value;
}
const pause = () => new Promise(resolve => setTimeout(resolve, 60));
const state = () => evaluate(`(() => ({
  tree: JSON.parse(document.querySelector('[data-tree]').dataset.tree),
  glass: window.__GLASS_STATUS__, dataset: {...document.documentElement.dataset},
  clip: getComputedStyle(document.body).clipPath,
  htmlBackground: getComputedStyle(document.documentElement).backgroundColor,
  bodyBackground: getComputedStyle(document.body).backgroundColor,
  terminalBackground: getComputedStyle(document.querySelector('.terminal-viewport')).backgroundColor,
  previews: document.querySelectorAll('.mosaic-preview').length,
  panes: Array.from(document.querySelectorAll('[data-pane-id]')).map(p => {
    const r=p.getBoundingClientRect(), h=p.closest('.mosaic-window').querySelector('.workspace-pane-toolbar').getBoundingClientRect();
    return {id:p.dataset.paneId, x:r.x,y:r.y,width:r.width,height:r.height,header:{x:h.x+Math.min(50,h.width/2),y:h.y+h.height/2}};
  })
}))()`);
const mouse = (type, x, y, buttons = 0) => send('Input.dispatchMouseEvent', { type, x, y, button: type === 'mouseMoved' ? 'none' : 'left', buttons, clickCount: type === 'mouseMoved' ? 0 : 1 });
function assertPanes(value) {
  assert.equal(value.panes.length, 3);
  assert.equal(new Set(value.panes.map(pane => pane.id)).size, 3);
  assert.equal(value.previews, 0);
  for (const pane of value.panes) { assert(pane.width > 20 && pane.height > 20, `collapsed pane: ${pane.id}`); }
  for (let a=0;a<value.panes.length;a++) for (let b=a+1;b<value.panes.length;b++) {
    const x=value.panes[a],y=value.panes[b];
    const overlapX=Math.min(x.x+x.width,y.x+y.width)-Math.max(x.x,y.x);
    const overlapY=Math.min(x.y+x.height,y.y+y.height)-Math.max(x.y,y.y);
    assert(overlapX <= 1 || overlapY <= 1, `overlapping panes: ${x.id}, ${y.id}`);
  }
}
const report = { tests: [] };
try {
  await send('Runtime.enable');
  const initial = await state(); report.initial = initial;
  assert.equal(initial.glass.nativeGlass, true);
  assert.equal(initial.glass.nativeCorners, true);
  assert.equal(initial.clip, 'none');
  assertPanes(initial);
  report.tests.push('DWM capability negotiated; no redundant CSS clip; three disjoint panes');
  for (let i=0;i<12;i++) {
    await evaluate(`Array.from(document.querySelectorAll('button')).find(b => b.textContent === 'Reset layout').click()`);
    await pause();
    const before=await state(), source=before.panes.find(p=>p.id==='Terminal'), target=before.panes.find(p=>p.id==='Plugin');
    const edge=i%4;
    const x=edge===0?target.x+8:edge===1?target.x+target.width-8:target.x+target.width/2;
    const y=edge===2?target.y+8:edge===3?target.y+target.height-8:target.y+target.height/2;
    await mouse('mouseMoved',source.header.x,source.header.y);
    await mouse('mousePressed',source.header.x,source.header.y,1);
    await mouse('mouseMoved',source.header.x+12,source.header.y+5,1);
    await mouse('mouseMoved',x,y,1); await pause();
    const during=await state(); assertPanes(during);
    assert.deepEqual(during.tree,before.tree,'dragging must not change the live layout');
    assert.deepEqual(during.panes,before.panes,'dragging must not resize the live panes');
    if(i%3===0) {
      await send('Input.dispatchKeyEvent',{type:'keyDown',key:'Escape',code:'Escape',windowsVirtualKeyCode:27});
      await send('Input.dispatchKeyEvent',{type:'keyUp',key:'Escape',code:'Escape',windowsVirtualKeyCode:27});
    }
    await mouse('mouseReleased',x,y); await pause();
    const after=await state(); assertPanes(after);
    if(i%3===0) assert.deepEqual(after.tree,before.tree,'Escape must preserve nested split ratios');
    else assert.notDeepEqual(after.tree,before.tree,'drop must actually rearrange the pane');
    assert.equal(await evaluate(`document.querySelectorAll('.pane-drop-hover, .tab-drag-source').length`),0);
  }
  report.tests.push('12 real WebView mouse drags across four edges, including 4 Escape cancellations; no overlap, duplicate, collapse, or leaked preview');
  await evaluate(`Array.from(document.querySelectorAll('button')).find(b => b.textContent === 'Reset layout').click()`); await pause();
  report.final=await state();
  console.log(JSON.stringify(report,null,2));
  await mkdir('test-results', { recursive: true });
  await writeFile('test-results/windows-ui-smoke.json',JSON.stringify(report,null,2));
} finally {
  socket.close();
  for (const request of pending.values()) clearTimeout(request.timer);
}

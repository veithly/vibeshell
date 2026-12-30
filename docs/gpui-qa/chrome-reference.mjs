// Run from an isolated archive of the release with the matching node_modules.
// No Tauri process or native profile: inject only synthetic stores and a ready
// detached handoff. The real App, TitleBar, SessionTabs, toolbar and CSS render.
import { build } from 'vite';
import { chromium } from 'playwright';
import { writeFileSync } from 'node:fs';
import { resolve } from 'node:path';

const out = resolve(process.argv[2]);
const launcher = process.argv.includes('--launcher') ? await import('./launcher-reference.mjs') : null;
const settingsFlow = process.argv.includes('--settings-flow');
const settingsClicks = process.argv.includes('--settings-clicks');
const preferences = settingsFlow || settingsClicks || process.argv.includes('--settings');
const fixtures = `
import i18n from './i18n';
import { useSettingsStore } from './stores/settingsStore';
import { useRuntimeCapabilitiesStore as runtime } from './stores/runtimeCapabilitiesStore';
import { useSessionStore } from './stores/sessionStore';
import { useFileWorkspaceStore as files } from './stores/fileWorkspaceStore';
const params = new URLSearchParams(location.search);
const mode = params.get('mode');
const zh = params.get('lang') === 'zh';
const title = zh ? '本地终端' : 'Local Shell';
i18n.changeLanguage(zh ? 'zh' : 'en');
const settings = useSettingsStore.getState().settings;
useSettingsStore.setState({ initialized: ${preferences}, initializeSettings: async () => {},
  settings: {...settings, appearance: {...settings.appearance, themeMode:'manual',
    theme: params.get('theme'), windowMaterialOpacity:1, terminalBackgroundOpacity:1}} });
runtime.setState({status:'ready', capabilities: {...runtime.getState().capabilities,
  platform:'macos', ${settingsFlow ? 'directoryTransfer:true,agentGateway:true,desktopUpdater:true,cliIpc:true,' : ''} windowControls:true, backgroundTunnels:true, localShell:true}});
useSessionStore.setState({fetchSessions:async()=>{}, attachLocalShellSession:async()=>true, createLocalShellSession:async()=>{},
  activeSessionId:mode==='empty'?null:'local',
  sessions:mode==='empty'?[]:[{id:'local', serverName:title, state:'connected', sessionType:'local'}]});
if (mode==='files') {
  for(const name of ['notes.txt', 'readme.txt']) files.getState().openFile({
    source:'local', sessionId:'local-files', path:'/'+name, name, size:0});
  files.getState().activateTab(null);
}
${settingsFlow ? `
import { useRecordingStore } from './stores/recordingStore';
window.addEventListener('fixture-recordings', () => {
  useRecordingStore.setState({recordings: [0, 1].map(i => {
    const id = 'ed1fab21-aadd-42b1-a222-fecb00aa440' + i;
    return {id, startedAt: 0, endedAt: i ? 3780 : 95,
      filePath: 'recordings/1970-01-01_00-00-00_' + id + '.capture.log'};
  })});
}, {once: true});
` : ''}
${launcher?.stores ?? ''}
const detachTarget = mode==='detached'?{kind:'terminal',sessionId:'local',title}:null;
`;

const result = await build({configFile:false, base:'./', publicDir:false, logLevel:'error',
  plugins:[{name:'fixture-state', enforce:'pre', transform(code,id) {
    // No native event source. Keep the real terminal in its listening state.
    if(id.endsWith('/@tauri-apps/api/event.js')) return code.replace(/async function listen\([^{]*\{/, '$& return () => {};');
    if(launcher && id.endsWith('/src/lib/tauri.ts')) return code.replace('Promise<InvokeResult<T>> {', '$&'+launcher.agents);
    if(id.endsWith('/src/main.tsx')) return code.replace(/^const detachTarget = .*;$/m,fixtures);
    if(id.endsWith('/DetachedWindow/DetachedWindow.tsx')) {
      return code.replace('void bootstrapWindow().then', 'if (location.search) {setReady(true); return;} void bootstrapWindow().then');
    }
  }}], build:{write:false, minify:false, target:'chrome105'}});
const assets = new Map(result.output.map(o=>[o.fileName, o.code ?? o.source]));
const browser = await chromium.launch({headless:true, args:['--disable-background-networking']});
const records = {};
try {
  for (const width of [1200,800]) for (const lang of ['en','zh']) for (const theme of ['paper-white','ink-black']) {
    const page = await browser.newPage({viewport:{width,height:width===1200?800:600}, deviceScaleFactor:1,serviceWorkers:'block'});
    await page.route('**/*', route=>{
      const url=new URL(route.request().url());
      const name=url.pathname.slice(1);
      const bytes=assets.get(name);
      if(url.origin!=='http://127.0.0.1' || bytes===undefined) return route.abort();
      const contentType = name.endsWith('.html')?'text/html; charset=utf-8':name.endsWith('.css')?'text/css':'text/javascript';
      return route.fulfill({contentType,body:bytes});
    });
    page.on('pageerror', e=>console.warn(e.message));
    const capture=async mode=>{
      const name=[width,lang,theme,mode].join('-');
      const root=page.locator('.titlebar-shell:visible');
      await root.waitFor({timeout:5000});
      await page.evaluate(async()=>{await document.fonts.ready; await Promise.all(document.getAnimations().filter(a=>a.effect.getTiming().iterations===1).map(a=>a.finished.catch(()=>{})));});
      const target = preferences ? page.locator('.workspace-overlay') : launcher && mode!=='empty'?page.getByRole('dialog'):root;
      records[name]=await target.evaluate((el,preferences)=>[el,...el.querySelectorAll('.window-control-macos,.session-tab-item,button,.titlebar-drag-gutter,.connection-card,.sticky,input,header,h2,.connection-marquee,textarea,footer,nav,.settings-section-heading,.settings-row,.settings-row-description,.settings-row-label,.settings-section-description,select,summary')].map(e=>{
        const {x,y,width,height}=e.getBoundingClientRect(), s=getComputedStyle(e);
        return {label:e.getAttribute('aria-label')||e.getAttribute('data-tab-kind')||e.classList[0],x,y,width,height,...(preferences||e.closest('[role=dialog]')?{color:s.color,edge:s.borderColor,font:s.font,...(preferences?{text:e.textContent.slice(0,75)}:{})}:{}),bg:s.backgroundColor,opacity:s.opacity,disabled:e.disabled};
      }),preferences);
      await page.screenshot({path:out+'/'+name+'.png',animations:'disabled'});
    };
    for (const mode of launcher || preferences ? ['empty'] : ['empty','local','files','detached']) {
      await page.mouse.move(400,400);
      await page.goto('http://127.0.0.1/index.html?'+new URLSearchParams({lang,theme,mode}));
      await page.locator('html[data-theme="'+theme+'"]').waitFor({timeout:5000});
      const banner=page.locator('.tauri-banner button:visible');
      if(await banner.isVisible()) await banner.click();
      await page.mouse.move(400,400);
      await page.waitForFunction(()=>Array.from(document.querySelectorAll(".titlebar-shell")).some(e=>e.offsetWidth && e.getBoundingClientRect().top===0),null,{timeout:3000});
      if(mode==='files') await page.locator('[data-tab-kind="file"]').last().waitFor({timeout:5000});
      if (preferences) {
        await page.locator('[aria-haspopup="menu"]:visible').first().click();
        await page.getByRole('menuitem', {name:lang==='zh'?'设置':'Settings',exact:true}).click({timeout:3000});
        await page.locator('#settings-appearance').waitFor({timeout:5000});
        await page.mouse.move(8,90);
        await capture('appearance');
        if (settingsFlow) {
          // Align the inner viewport without triggering Chromium's additional
          // scrollIntoView scroll of the outer application shell.
          const sections = page.locator('.settings-section');
          const names = ['appearance', 'terminal', 'cloud', 'prediction', 'ssh', 'files',
            'security', 'network', 'recording', 'guard', 'gateway', 'skills', 'about'];
          if (await sections.count() !== names.length) throw Error('Settings sections changed');
          for (const [index, name] of names.entries()) {
            if (!index) continue;
            await sections.nth(index).evaluate(section => {
              const viewport = section.parentElement.parentElement;
              if (viewport.scrollHeight <= viewport.clientHeight) throw Error('No settings viewport');
              viewport.scrollTop += section.getBoundingClientRect().top - viewport.getBoundingClientRect().top - 24;
            });
            await capture(name);
            if (name === 'recording') {
              await page.evaluate(() => window.dispatchEvent(new Event('fixture-recordings')));
              await page.locator('[title="' + (lang === 'zh' ? '删除录制' : 'Delete recording') + '"]').first().waitFor();
              await capture('recorded');
            }
            if (name === 'about') {
              await sections.nth(index).locator('summary').click();
              await page.mouse.move(8,90);
              await sections.nth(index).evaluate(section => {
                const viewport = section.parentElement.parentElement;
                viewport.scrollTop += section.getBoundingClientRect().top - viewport.getBoundingClientRect().top - 24;
              });
              await capture('license');
            }
          }
        } else if (settingsClicks) {
          const nav = page.locator('.settings-navigation button');
          if (width === 800 && lang === 'en' && theme === 'paper-white') {
            await page.mouse.move(300,400);
            await page.mouse.wheel(0,270);
            await page.waitForTimeout(180);
            await capture('wheel');
          }
          for (const [index, name] of ['appearance','terminal','ssh','security','about'].entries()) {
            if (!index) continue;
            await nav.nth(index).click();
            await page.mouse.move(8,90);
            await capture(name);
          }
        } else {
          const nav = page.locator('.settings-navigation button');
          await nav.nth(1).click();
          await page.mouse.move(8,90);
          await capture('terminal');
        }
        await page.locator('.workspace-overlay header button').click();
        await page.locator('.workspace-overlay').waitFor({state:'hidden', timeout:3000});
        continue;
      }
      await capture(mode);
      if (launcher) await launcher.run(page,capture);
      if(mode==='files'&&lang==='en'&&theme==='paper-white'){
        await page.locator('[data-tab-kind="file"]').first().hover();
        await capture('hover');
        await page.locator('[aria-haspopup="menu"]:visible').first().click();
        await page.getByRole('menu').waitFor({timeout:5000});
        await capture('more');
        await page.keyboard.press('Escape');
      }
    }
    await page.close();
  }
  writeFileSync(out+'/geometry.json',JSON.stringify(records,null,2));
} finally { await browser.close(); }

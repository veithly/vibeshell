// Run from an isolated release/dev archive with Vite, Playwright and Chromium
// already available. Replace the app entry only, not DatabaseConsole or its CSS.
import { build } from 'vite';
import { chromium } from 'playwright';
import { readdirSync } from 'node:fs';
import { resolve } from 'node:path';

const out = resolve(process.argv[2]);
if (readdirSync(out).length) throw new Error('Use a new empty output directory.');

const fixtures = `
import React from 'react';
import ReactDOM from 'react-dom/client';
import './styles.css';
import './glass.css';
import i18n from './i18n';
import { useThemeSync } from './lib/useThemeSync';
import { ConfirmationProvider } from './components/ConfirmDialog/ConfirmationProvider';
import { DatabaseConsole } from './components/PluginDashboards/DatabaseConsole';
import { useDbConnectionsStore as db } from './stores/dbConnectionsStore';
import { useSettingsStore } from './stores/settingsStore';
import { useRuntimeCapabilitiesStore as runtime } from './stores/runtimeCapabilitiesStore';

const params = new URLSearchParams(location.search);
i18n.changeLanguage(params.get('lang'));
const settings = useSettingsStore.getState().settings;
useSettingsStore.setState({
  initializeSettings: async () => {},
  settings: {...settings, appearance: {...settings.appearance, themeMode:'manual',
    theme: params.get('theme'), windowMaterialOpacity:1, terminalBackgroundOpacity:1}},
});
runtime.setState({
  load: async () => {}, status: 'ready',
  capabilities: {...runtime.getState().capabilities, platform:'macos', windowControls:true},
});
const rows = Array.from({length:101}, (_, i) => [
  String(i + 1), i % 2 ? 'West' : 'East', i % 3 ? 'ready' : null,
]);
db.setState({
  initialized:true,
  connections:[{
    id:'one', name:'Reporting', host:'127.0.0.1', port:5432,
    username:'fixture', engine:'postgresql', defaultDatabase:'sample',
  }],
  statuses:{one:{status:'ok',result:{ok:true,serverVersion:'16.2',latencyMs:2}}},
  databases:{one:['sample','warehouse']},
  tables:{'one::sample':['public.orders','public.products']},
  loadTables: async () => ['public.orders','public.products'],
  loadColumns: async () => ['id','region','status'].map((name,i) => ({
    name, dataType:i?'text':'integer', nullable:i===2, defaultValue:null,
  })),
  query: async () => ({
    rows, columns:['id','region','status'], durationMs:2, rowsAffected:null, truncated:false,
  }),
});

function Fixture() {
  useThemeSync();
  return <ConfirmationProvider>
    <div className="plugin-dashboard h-screen bg-tokyo-bg text-tokyo-fg"><DatabaseConsole/></div>
  </ConfirmationProvider>;
}
ReactDOM.createRoot(document.getElementById('root')).render(<Fixture/>);
`;

const result = await build({
  configFile:false, base:'./', publicDir:false, logLevel:'error',
  plugins:[{
    name:'database-fixture', enforce:'pre',
    transform(code,id) {
      if (id.endsWith('/src/main.tsx')) return fixtures;
    },
  }],
  build:{write:false, minify:false, target:'chrome105'},
});
const assets = new Map(result.output.map(o => [o.fileName, o.code ?? o.source]));

async function capture(browser, width, lang, theme) {
  const page = await browser.newPage({
    viewport:{width,height:width===800 ? 600 : 800}, deviceScaleFactor:1, serviceWorkers:'block',
  });
  await page.route('**/*', route => {
    const url = new URL(route.request().url());
    const name = url.pathname.slice(1);
    const body = assets.get(name);
    if (url.origin !== 'http://127.0.0.1' || body === undefined) return route.abort();
    const contentType = name.endsWith('.html') ? 'text/html; charset=utf-8' :
      name.endsWith('.css') ? 'text/css' : 'text/javascript';
    return route.fulfill({contentType, body});
  });
  page.setDefaultTimeout(4000);
  await page.goto('http://127.0.0.1/index.html?' + new URLSearchParams({lang,theme}));
  await page.locator('html[data-theme="' + theme + '"]').waitFor();
  const click = text => page.getByText(text, {exact:true}).first().click();
  await click('Reporting');
  await click('sample');
  await click('orders');
  await page.locator('tbody').waitFor();
  for (const name of ['data','structure','sql']) {
    if (name === 'structure') await click(lang === 'zh' ? '结构' : 'Structure');
    if (name === 'sql') {
      await click('SQL');
      await page.locator('textarea').fill('SELECT 42');
      await page.locator('textarea').blur();
    }
    await page.mouse.move(2,2);
    await page.evaluate(() => document.fonts.ready);
    const stem = [width,lang,theme,name].join('-');
    const rects = await page.locator('.dashboard-header,aside,button[aria-pressed],th,tbody tr:first-child td,textarea')
      .evaluateAll(elements => elements.map(e => {
        const {x,y,width,height} = e.getBoundingClientRect();
        return [e.classList[0],x,y,width,height];
      }));
    console.log(stem, JSON.stringify(rects));
    await page.screenshot({path:out + '/' + stem + '.png', animations:'disabled'});
  }
  await page.close();
}

const browser = await chromium.launch({headless:true, args:['--disable-background-networking']});
try {
  for (const width of [800,1200]) {
    for (const lang of ['en','zh']) {
      for (const theme of ['ink-black','paper-white']) await capture(browser, width, lang, theme);
    }
  }
} finally {
  await browser.close();
}

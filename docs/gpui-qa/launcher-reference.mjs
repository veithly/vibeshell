// Companion to chrome-reference.mjs --launcher. The browser has no native IPC.
// Fixtures mirror visual_tests::capture_launcher; no localStorage from the user.
export const stores = `
import {useLocalShellStore as local} from './stores/localShellStore';
import {useServerStore as servers} from './stores/serverStore';
const shells = [['zsh','Zsh'],['bash','Bash'],['sh','POSIX Shell']].map(
  ([id,name]) => ({id,name,path:'/bin/'+id,shellType:id,isDefault:id==='sh'}));
local.setState({availableShells:shells,defaultShell:shells[2],
  fetchAvailableShells:async()=>{},fetchDefaultShell:async()=>{}});
servers.setState({groups:[{id:'lab',name:'Lab'}],fetchServers:async()=>{},fetchGroups:async()=>{},
  servers:params.has('blank')?[]:['Alpha','Beta','Gamma'].map((name,i)=>({
    id:name,name,host:name.toLowerCase()+'.invalid',username:'ops',port:22+i,
    group_id:i===1?'lab':undefined,tags:i===1?['shared']:[]}))});
`;

export const agents = `if(command==='coding_agent_list') return {success:true,data:
  ['Claude Code','Codex','OpenCode','Pi'].map((name,i)=>({
    name,id:['claude','codex','opencode','pi'][i],installed:false,
    startModes:['new','continue_last','resume_picker'].slice(0,i===2?2:3),
    accessModes:['default','read_only','auto_edit'].slice(0,i===3?2:3)
  }))};`;

export async function run(page, capture) {
  const dialog = page.getByRole('dialog');
  const modes = dialog.locator('.workspace-action');
  const toggle = dialog.locator('input').locator('../..').locator('.icon-button');
  const open = async () => {
    await page.locator('.session-new-action').click();
    await dialog.waitFor({timeout:4000});
  };
  const snap = async mode => {
    await page.mouse.move(5,60);
    await capture(mode);
  };
  await open();
  await snap('local-list');
  await toggle.nth(1).click();
  await snap('local-grid');
  await toggle.first().click();
  await modes.nth(1).click();
  await snap('ssh-list');
  await toggle.nth(1).click();
  await snap('ssh-grid');
  await dialog.locator('input').fill('shared');
  await snap('tag');
  const remove = dialog.getByRole('button', {name:'Delete Beta'});
  const review = page.getByRole('alertdialog');
  await page.mouse.move(page.viewportSize().width===800?86:150,308);
  await capture('hover');
  for (const path of ['keep','escape','close','backdrop']) {
    await remove.click();
    const cancel = review.locator('footer button').first();
    if (!await cancel.evaluate(el=>el===document.activeElement)) throw Error('Unsafe review focus');
    if (path==='keep') {
      await snap('confirm');
      await cancel.click();
    } else if (path==='escape') {
      await page.keyboard.press('Shift+Tab');
      await snap('focus');
      await page.keyboard.press('Escape');
    } else if (path==='close') {
      await review.locator('header button').click();
    } else {
      await page.mouse.click(5,60);
    }
    await review.waitFor({state:'hidden',timeout:4000});
    if (await dialog.locator('input').inputValue()!=='shared' ||
        await dialog.locator('.connection-card').count()!==1 ||
        !await remove.evaluate(el=>el===document.activeElement)) throw Error('Lost picker after '+path);
    await snap(path);
  }
  await modes.nth(2).click();
  await dialog.locator('.coding-agent-tool').first().waitFor({timeout:4000});
  await snap('agent');
  await modes.nth(1).click();
  await page.keyboard.press('Escape');
  await dialog.waitFor({state:'hidden',timeout:4000});
  await page.goto(page.url()+'&blank');
  const banner = page.locator('.tauri-banner button:visible');
  if (await banner.isVisible()) await banner.click();
  await open();
  await snap('no-servers');
}

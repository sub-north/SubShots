// Exercise the release Studio without launching another recorder or registering hotkeys.
import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {mkdtemp,readdir,readFile} from 'node:fs/promises';
import path from 'node:path';
import {setTimeout as delay} from 'node:timers/promises';

const dir=await mkdtemp(path.resolve('src-tauri/target/onboarding-studio-'));
const p=spawn(path.resolve(process.argv[2]),['--clipflow-studio-host'],{windowsHide:true,stdio:['pipe','pipe','pipe'],env:{
  ...process.env,APPDATA:dir,LOCALAPPDATA:dir,WEBVIEW2_USER_DATA_FOLDER:dir,
  WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS:'--remote-debugging-port=0 --remote-debugging-address=127.0.0.1'
}});
p.stdout.resume();
p.stderr.resume();
function frame(message){
  const data=Buffer.from(JSON.stringify(message));
  const length=Buffer.alloc(4);
  length.writeUInt32LE(data.length);
  p.stdin.write(Buffer.concat([length,data]));
}
async function portFile(dir){
  for(const child of await readdir(dir,{withFileTypes:true})){
    const name=path.join(dir,child.name);
    if(child.name==='DevToolsActivePort')return name;
    if(child.isDirectory()){const match=await portFile(name).catch(()=>null);if(match)return match;}
  }
}
let socket;
try{
  frame({Startup:{pinned:false,restore:{draft:null,placement:null}}});
  let page;
  for(let i=0;i<60 && !page;i++){
    if(p.exitCode!==null)throw Error('Isolated Studio exited');
    try{
      const port=parseInt(await readFile(await portFile(dir),'utf8'),10);
      const pages=await (await fetch('http://127.0.0.1:'+port+'/json/list')).json();
      page=pages.find(t=>t.type==='page' && /^https?:\/\/tauri\.localhost\//.test(t.url));
    }catch{}
    if(!page)await delay(200);
  }
  assert.ok(page,'Expected isolated Studio');
  socket=new WebSocket(page.webSocketDebuggerUrl);
  await new Promise((ok,fail)=>{socket.onopen=ok;socket.onerror=fail});
  const result=await new Promise((ok,fail)=>{
    const timeout=setTimeout(()=>fail(Error('Native status timed out')),15000);
    socket.onmessage=e=>{const m=JSON.parse(e.data);if(m.id===1){clearTimeout(timeout);ok(m.result?.result?.value)}};
    socket.send(JSON.stringify({id:1,method:'Runtime.evaluate',params:{
      expression:"window.__TAURI__.core.invoke('share_action',{request:{action:'status'}})",awaitPromise:true,returnByValue:true
    }}));
  });
  assert.equal(result?.linked,false);
  assert.equal(typeof result.publisherReady,'boolean');
  console.log('PASS isolated release Studio native IPC. Publisher configured:',result.publisherReady);
}finally{
  socket?.close();
  if(p.exitCode===null){frame('Exit');p.stdin.end();}
}

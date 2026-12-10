// Supply the installed Wrangler package.json, a Wrangler dry-run callback bundle and a test MP4.
import assert from 'node:assert/strict';
import {createRequire} from 'node:module';
import path from 'node:path';
import {readFile,realpath} from 'node:fs/promises';
const [wrangler,bundle,clip]=process.argv.slice(2);
const {Miniflare,convertV4MiniflareOptions}=createRequire(await realpath(path.resolve(wrangler)))('miniflare');
const runtime=new Miniflare(convertV4MiniflareOptions({
  workers:[
    {name:'player',modules:true,script:await readFile(new URL('./player.mjs',import.meta.url),'utf8'),r2Buckets:['CLIPS'],compatibilityDate:'2026-06-01'},
    {name:'callback',modules:true,script:await readFile(bundle,'utf8'),compatibilityDate:'2026-06-01'}
  ]
}));
try {
  const callback=await runtime.getWorker('callback');
  const result=await callback.fetch('https://subclips.example.workers.dev/oauth/callback?code=test&state=state',{redirect:'manual'});
  assert.equal(result.status,302);
  assert.equal(result.headers.get('Location'),'http://127.0.0.1:42791/callback?code=test&state=state');
  const worker=await runtime.getWorker('player');
  const bucket=await runtime.getR2Bucket('CLIPS','player');
  const id=(Math.floor(Date.now()/1000)+600)+'-'+'ab'.repeat(16);
  const key='subclips/'+id+'.mp4';
  const file=await readFile(clip);
  await bucket.put(key,file);
  const url='https://player.test/';
  assert.equal(await (await worker.fetch(url+'.well-known/subclips-player')).text(),'subclips-player-v1');
  assert.match(await (await worker.fetch(url+'watch/'+id)).text(),/<video /);
  const media=url+'media/'+id;
  assert.deepEqual(Buffer.from(await (await worker.fetch(media)).arrayBuffer()),file);
  const part=await worker.fetch(media,{headers:{Range:'bytes=0-63'}});
  assert.equal(part.status,206);
  assert.deepEqual(Buffer.from(await part.arrayBuffer()),file.subarray(0,64));
  await bucket.delete(key);
  assert.equal((await worker.fetch(media)).status,404);
  assert.equal((await worker.fetch(url+'watch/'+id)).status,404);
  console.log('PASS Cloudflare local workerd callback and R2 put, watch, full MP4, seek and deletion');
} finally {await runtime.dispose();}

// Test-only loopback adapter for the Cloudflare object API and Worker binding.
import http from 'node:http';
import {writeFileSync} from 'node:fs';
import {Readable} from 'node:stream';
import player from './player.mjs';
import publisher from './publisher-callback.mjs';
const objects=new Map();
const server=http.createServer(async(req,res)=>{
  try {
    const url=new URL(req.url,'http://localhost');
    if (url.pathname==='/mock-consent'){
      const callback=url.searchParams.get('redirect_uri')==='http://127.0.0.1:42791/callback'
        ? new URL('http://127.0.0.1:42791/callback') : new URL('/oauth/callback','http://'+req.headers.host);
      callback.searchParams.set('state',url.searchParams.get('state'));
      callback.searchParams.set('code','browser-fixture-code');
      res.writeHead(302,{Location:callback.href}).end();return;
    }
    if(url.pathname==='/oauth/callback'){
      const redirect=await publisher.fetch(new Request(url));
      res.writeHead(redirect.status,Object.fromEntries(redirect.headers)).end();return;
    }
    if (url.pathname.startsWith('/client/v4/')) {
      if(req.headers.authorization!=='Bearer fixture-token'){res.writeHead(401).end();return;}
      const path=url.pathname.slice('/client/v4'.length);
      const reply=(status,data)=>res.writeHead(status,{'Content-Type':'application/json'}).end(JSON.stringify(data));
      if(path==='/accounts' && req.method==='GET') return reply(200,{success:true,result:[{id:'a'.repeat(32),name:'Fixture'}],result_info:{total_count:1}});
      if(path.endsWith('/r2/buckets')) return reply(403,{success:false,errors:[{code:10042}]});
      if(path.endsWith('/schedules')){
        const parts=[]; for await(const chunk of req)parts.push(chunk);
        const schedules=JSON.parse(Buffer.concat(parts).toString());
        return reply(200,{success:Array.isArray(schedules)&&schedules[0]?.cron==='17 * * * *'});
      }
      if(path.includes('/workers/scripts/') && req.method==='PUT'){
        const form=await new Request('http://localhost/',{method:'POST',headers:req.headers,body:Readable.toWeb(req),duplex:'half'}).formData();
        const metadata=JSON.parse(form.get('metadata'));
        const script=form.get(metadata.main_module);
        const ok=metadata.bindings.some(b=>b.name==='CLIPS'&&b.bucket_name==='test-bucket') && (await script.text()).includes('subclips-player-v1');
        return reply(200,{success:ok});
      }
      return reply(404,{success:false});
    }
    if (url.pathname.startsWith('/objects')) {
      if(req.headers.authorization!=='Bearer fixture-token'){res.writeHead(401).end();return;}
      const key=url.pathname.slice('/objects/'.length);
      let result={};
      if(req.method==='GET') result=[...objects].map(([key,data])=>({key,size:data.length}));
      if(req.method==='PUT'){const chunks=[];for await(const chunk of req)chunks.push(chunk);objects.set(key,Buffer.concat(chunks));}
      if(req.method==='DELETE')objects.delete(key);
      res.writeHead(200,{'Content-Type':'application/json'}).end(JSON.stringify({success:true,result,result_info:{}}));return;
    }
    const env={CLIPS:{
      head:async k=>objects.has(k)?{size:objects.get(k).length}:null,
      get:async(k,opts)=>{
        const body=objects.get(k);if(!body)return null;
        const m=/^bytes=(\d+)-(\d*)$/.exec(opts.range?.get('range')||'');
        if(!m)return {size:body.length,body};
        const start=Number(m[1]),end=m[2]?Math.min(Number(m[2])+1,body.length):body.length;
        return {size:body.length,body:body.subarray(start,end),range:{offset:start,length:end-start}};
      }
    }};
    const reply=await player.fetch(new Request(url,{method:req.method,headers:req.headers}),env);
    res.writeHead(reply.status,Object.fromEntries(reply.headers));
    if(reply.body)Readable.fromWeb(reply.body).pipe(res);else res.end();
  }catch{res.writeHead(500).end();}
});
server.listen(0,'127.0.0.1',()=>writeFileSync(process.argv[2],String(server.address().port)));

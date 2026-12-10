// Test-only loopback adapter for the Cloudflare object API and Worker binding.
import http from 'node:http';
import {writeFileSync} from 'node:fs';
import {Readable} from 'node:stream';
import player from './player.mjs';
const objects=new Map();
const server=http.createServer(async(req,res)=>{
  try {
    const url=new URL(req.url,'http://localhost');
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

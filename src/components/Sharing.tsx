import {useState} from 'react';
import {clipflow} from '../lib/bridge';
import type {ClipMetadata} from '../lib/types';

type Inventory = {bucket:string;player:string;limitMiB:number;items:{id:string;bytes:number}[]};
async function action<T>(action:string, fields:Record<string,unknown>={}):Promise<T> {
  return window.__TAURI__!.core.invoke<T>('share_action',{request:{...fields,action}});
}
const button='rounded border border-white/20 px-3 py-1.5 disabled:opacity-50';
const input='rounded bg-slate-800 px-2 py-1 text-white';
export default function Sharing({clips}:{clips:ClipMetadata[]}) {
  const [mode,setMode]=useState(()=>localStorage.getItem('subclips-sharing-mode')||'new');
  const [open,show]=useState(false), [busy,working]=useState(false), [message,notify]=useState('');
  const [inv,inventory]=useState<Inventory>(), [linked,link]=useState(false);
  const [account,A]=useState(''),[bucket,B]=useState(''),[player,P]=useState(''),[client,C]=useState(''),[token,T]=useState('');
  const [advanced,F]=useState(false),[path,S]=useState(''),[days,D]=useState(7),[limit,L]=useState(1024);
  const [trim,M]=useState(false),[start,X]=useState(0),[end,Y]=useState(0),[url,U]=useState('');
  const [confirmDelete,confirm]=useState('');
  const run=async(fn:()=>Promise<void>)=>{working(true);notify('');try{await fn()}catch(e){notify(String(e))}finally{working(false)}};
  const choose=(value:string)=>{localStorage.setItem('subclips-sharing-mode',value);setMode(value)};
  const update=(data:Inventory)=>{inventory(data);L(data.limitMiB);link(true)};
  const enter=()=>void run(async()=>{choose('share');show(true);const s=await action<{linked:boolean}>('status');link(s.linked);if(s.linked)update(await action('list'))});
  return <section className="relative z-10 shrink-0 overflow-auto bg-slate-950 px-4 py-1 text-sm text-slate-200" style={{maxHeight:'55vh'}}>
    {mode==='new' && <span>Where should clips be saved? </span>}
    {mode==='new' && <button className={button} onClick={()=>choose('local')}>Local only</button>}
    <button className={button} disabled={busy} onClick={()=>open?show(false):enter()}>{open?'Close sharing':mode==='new'?'Local + Share':'Sharing'}</button>
    {open && <fieldset disabled={busy} className="my-2 flex flex-wrap items-center gap-3">
      {!linked && <>
        <details className="w-full"><summary>Set up your first Cloudflare account</summary>
          <ol className="ml-6 list-decimal">
            <li>Create a Cloudflare account and verify your email. You can use Local only until you are ready.</li>
            <li>Review Cloudflare’s billing terms before enabling R2. Create a private bucket dedicated to your shared clips.</li>
            <li>Deploy the supplied Sub Clips player with the CLIPS binding pointing to that bucket. Enable its hourly cleanup trigger.</li>
            <li>In Manage Account → OAuth clients, register a private desktop client with S256 PKCE, no client secret, and permission to read and write objects in your bucket. Use the player’s HTTPS origin followed by /oauth/callback as its redirect URL.</li>
            <li>Enter the account ID, bucket, player origin and public client ID below. Link Cloudflare opens the consent page in your browser.</li>
          </ol></details>
        {([['Account ID',account,A],['Bucket',bucket,B],['Player HTTPS origin',player,P]] as const).map(([name,value,set])=><label key={name}>{name} <input className={input} value={value} onChange={e=>set(e.target.value.trim())}/></label>)}
        <label><input type="checkbox" checked={advanced} onChange={e=>F(e.target.checked)}/> Advanced bucket token</label>
        {advanced?<label>Bucket-scoped API token <input type="password" className={input} value={token} onChange={e=>T(e.target.value)}/></label>:<label>Public client ID <input className={input} value={client} onChange={e=>C(e.target.value.trim())}/></label>}
        <button className={button} onClick={()=>run(async()=>{try{update(await action(advanced?'fallback':'oauth',{account,bucket,player,client,token:advanced?token:''}))}finally{T('')}})}>Link Cloudflare</button>
      </>}
      {linked && <>
        <button className={button} onClick={()=>run(async()=>update(await action('list')))}>Refresh storage</button>
        {inv && <>
          <span>{inv.bucket} · {(inv.items.reduce((n,i)=>n+i.bytes,0)/1048576).toFixed(1)} MiB used</span>
          <label>Limit (MiB) <input type="number" className={input} value={limit} onChange={e=>L(Number(e.target.value))}/></label>
          <button className={button} onClick={()=>run(async()=>update(await action('limit',{limitMiB:limit})))}>Save limit</button>
          <label>Clip <select className={input} value={path} onChange={e=>{S(e.target.value);X(0);Y(clips.find(c=>c.path===e.target.value)?.duration_seconds||0);U('')}}><option value="">Select recording</option>{clips.filter(c=>c.path.toLowerCase().endsWith('.mp4')).map(c=><option key={c.path} value={c.path}>{c.file_name}</option>)}</select></label>
          <label><input type="checkbox" checked={trim} onChange={e=>M(e.target.checked)}/> Trim a copy</label>
          {trim && <><label>Start (s) <input className={input} type="number" value={start} onChange={e=>X(+e.target.value)}/></label><label>End (s) <input className={input} type="number" value={end} onChange={e=>Y(+e.target.value)}/></label></>}
          <label>Link expires in <input className={input} type="number" min="1" max="30" value={days} onChange={e=>D(+e.target.value)}/> days</label>
          <button className={button} disabled={!path} onClick={()=>run(async()=>{
            if(!Number.isInteger(days)||days<1||days>30)throw Error('Choose 1–30 days.');
            if(trim && !(start>=0 && end>start && end<=(clips.find(c=>c.path===path)?.duration_seconds||0)))throw Error('Check the trim range.');
            const upload=trim?(await clipflow.trimClip(path,start,end,false)).path:path;
            const result=await action<{url:string}>('upload',{path:upload,days});U(result.url);
            update(await action('list'));
          })}>Upload selected clip</button>
          {url && <button className={button} onClick={()=>run(async()=>{await navigator.clipboard.writeText(url);notify('Link copied.')})}>Copy watch link</button>}
          <ul className="w-full">{inv.items.map(i=><li key={i.id}>Expires {new Date(+i.id.slice(0,10)*1000).toLocaleString()} · {(i.bytes/1048576).toFixed(1)} MiB <button className={button} onClick={()=>run(async()=>{await navigator.clipboard.writeText(inv.player+'/watch/'+i.id);notify('Link copied.')})}>Copy link</button> <button className={button} onClick={()=>run(async()=>{if(confirmDelete!==i.id){confirm(i.id);return}confirm('');update(await action('delete',{id:i.id}));U('')})}>{confirmDelete===i.id?'Confirm deletion':'Delete cloud copy'}</button></li>)}</ul>
        </>}
        <button className={button} onClick={()=>run(async()=>{await action('unlink');link(false);inventory(undefined);U('');choose('local');show(false)})}>Unlink on this PC</button>
      </>}
      {!linked && <button className={button} onClick={()=>{choose('local');show(false);T('')}}>Use local only</button>}
    </fieldset>}
    {busy&&<span role="status"> Working…</span>}{open&&message&&<p role="status">{message}</p>}
  </section>
}


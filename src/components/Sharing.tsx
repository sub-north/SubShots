import {useState} from 'react';
import {clipflow} from '../lib/bridge';
import type {ClipMetadata} from '../lib/types';

type Inventory = {bucket:string;player:string;limitMiB:number;items:{id:string;bytes:number}[]};
type Setup = {linked:boolean;publisherReady?:boolean;stage?:'select'|'billing'|'approve'|'setup'|'ready';accounts?:{id:string;name:string}[];account?:string};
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
  const [setup,setSetup]=useState<Setup>({linked:false});
  const [signedUp,setSignedUp]=useState(false);
  const run=async(fn:()=>Promise<void>)=>{working(true);notify('');try{await fn()}catch(e){notify(String(e))}finally{working(false)}};
  const choose=(value:string)=>{localStorage.setItem('subclips-sharing-mode',value);setMode(value)};
  const update=(data:Inventory)=>{inventory(data);L(data.limitMiB);link(true)};
  const sync=async(s:Setup)=>{setSetup(s);link(s.linked);if(s.linked)update(await action('list'))};
  const advance=(name:string,fields:Record<string,unknown>={})=>void run(async()=>sync(await action<Setup>(name,fields)));
  const enter=()=>void run(async()=>{choose('share');show(true);await sync(await action<Setup>('status'))});
  return <section className="relative z-10 shrink-0 overflow-auto bg-slate-950 px-4 py-1 text-sm text-slate-200" style={{maxHeight:'55vh'}}>
    {mode==='new' && <span>Where should clips be saved? </span>}
    {mode==='new' && <button className={button} onClick={()=>choose('local')}>Local only</button>}
    <button className={button} disabled={busy} onClick={()=>open?show(false):enter()}>{open?'Close sharing':mode==='new'?'Local + Share':'Sharing'}</button>
    {open && <fieldset disabled={busy} className="my-2 flex flex-wrap items-center gap-3">
      {!linked && <>
        {!setup.stage && <>
        <button className={button} onClick={()=>run(async()=>{await action('signup');setSignedUp(true)})}>Create Account</button>
        <button className={button} disabled={setup.publisherReady===false} onClick={()=>advance('connect')}>{signedUp?'Continue after signup':'Link Existing Account'}</button>
        {setup.publisherReady===false && <span>Public linking is awaiting Sub Clips publisher registration.</span>}
        {signedUp && <span>Verify your email in the browser, then return here to link your account.</span>}
        <details className="w-full"><summary>Advanced Settings</summary>
        {([['Account ID',account,A],['Bucket',bucket,B],['Player HTTPS origin',player,P]] as const).map(([name,value,set])=><label key={name}>{name} <input className={input} value={value} onChange={e=>set(e.target.value.trim())}/></label>)}
        <label><input type="checkbox" checked={advanced} onChange={e=>F(e.target.checked)}/> Advanced bucket token</label>
        {advanced?<label>Bucket-scoped API token <input type="password" className={input} value={token} onChange={e=>T(e.target.value)}/></label>:<label>Public client ID <input className={input} value={client} onChange={e=>C(e.target.value.trim())}/></label>}
        <button className={button} onClick={()=>run(async()=>{try{update(await action(advanced?'fallback':'oauth',{account,bucket,player,client,token:advanced?token:''}))}finally{T('')}})}>Link Cloudflare</button>
        </details></>}
        {setup.stage==='select' && <><span>Choose your Cloudflare account</span>{setup.accounts?.map(a=>
          <button key={a.id} className={button} onClick={()=>advance('select',{account:a.id})}>{a.name}</button>)}</>}
        {setup.stage==='billing' && <>
          <span>Cloudflare requires an R2 subscription. Review the terms and approve activation in your browser. Usage above the included allowance can incur charges.</span>
          <button className={button} onClick={()=>advance('billing')}>Review billing in Cloudflare</button>
          <button className={button} onClick={()=>advance('recheck')}>Check activation</button>
        </>}
        {(setup.stage==='approve'||setup.stage==='setup') && <>
          <span>Set up a private clip bucket, web player and hourly expiry cleanup in {setup.accounts?.find(a=>a.id===setup.account)?.name || 'your account'}. Sub Clips will register a workers.dev address if needed. Storage, requests and scheduled runs may incur charges.</span>
          <button className={button} onClick={()=>advance('provision',{approved:true})}>{setup.stage==='setup'?'Resume sharing setup':'Approve sharing setup'}</button>
        </>}
        {setup.stage && <button className={button} onClick={()=>advance('unlink')}>Disconnect on this PC</button>}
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


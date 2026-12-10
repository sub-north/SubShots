// Bind CLIPS to the owner's private R2 bucket. Only published share objects
// are addressable. Management and credentials are never exposed by this worker.
const headers = {
  'Cache-Control': 'private, no-store',
  'Referrer-Policy': 'no-referrer',
  'X-Content-Type-Options': 'nosniff',
  'Content-Security-Policy': "default-src 'none'; media-src 'self'; style-src 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'"
};

export default {
  async scheduled(_event, env) {
    const now = Math.floor(Date.now()/1000);
    let cursor;
    do {
      const page = await env.CLIPS.list({prefix:'subclips/',cursor,limit:500});
      const expired = page.objects.filter(({key}) => /^subclips\/\d{10}-[a-f0-9]{32}\.mp4$/.test(key)
        && Number(key.slice(9,19)) <= now).map(({key}) => key);
      if (expired.length) await env.CLIPS.delete(expired);
      cursor = page.truncated ? page.cursor : undefined;
    } while (cursor);
  },
  async fetch(request, env) {
    if (!['GET', 'HEAD'].includes(request.method)) {
      return new Response(null, {status: 405, headers: {...headers, Allow: 'GET, HEAD'}});
    }
    const url = new URL(request.url);
    if (url.pathname === '/.well-known/subclips-player') {
      return new Response(request.method === 'HEAD' ? null : 'subclips-player-v1', {headers});
    }
    if (url.pathname === '/oauth/callback') {
      const callback = new URL('http://127.0.0.1:42791/callback');
      for (const field of ['code','state','error']) {
        if (url.searchParams.has(field)) callback.searchParams.set(field,url.searchParams.get(field));
      }
      return new Response(null,{status:302,headers:{...headers,Location:callback.href}});
    }
    const match = /^\/(watch|media)\/(\d{10}-[0-9a-f]{32})$/.exec(url.pathname);
    const missing = () => new Response(request.method === 'HEAD' ? null : 'Clip unavailable', {status: 404, headers});
    if (!match) return missing();
    const [, route, id] = match;
    if (Number(id.slice(0,10)) * 1000 <= Date.now()) return missing();
    const key = 'subclips/' + id + '.mp4';
    const media = route === 'media';
    const range = request.headers.get('Range');
    const object = media && request.method === 'GET'
      ? await env.CLIPS.get(key, range ? {range: request.headers} : {})
      : await env.CLIPS.head(key);
    if (!object) return missing();
    if (!media) {
      const html = '<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Shared clip · Sub Clips</title><style>body{margin:0;background:#101116;color:#fff;font:1rem system-ui}main{max-width:75rem;margin:auto;padding:1rem}video{width:100%;max-height:85vh;background:#000}</style><main><h1>Sub Clips</h1><video controls playsinline preload="metadata" aria-label="Shared clip" src="/media/' + id + '"></video></main></html>';
      return new Response(request.method === 'HEAD' ? null : html, {headers: {...headers, 'Content-Type': 'text/html; charset=utf-8'}});
    }
    const responseHeaders = {...headers, 'Content-Type': 'video/mp4', 'Accept-Ranges': 'bytes', 'Content-Length': String(object.size)};
    const part = object.range;
    if (part) {
      const start = part.offset ?? Math.max(0, object.size - part.suffix);
      const length = Math.min(part.length ?? object.size - start, object.size - start);
      if (!(length > 0)) {
        await object.body?.cancel();
        return new Response(null, {status: 416, headers: {...headers, 'Content-Range': 'bytes */' + object.size}});
      }
      responseHeaders['Content-Range'] = `bytes ${start}-${start + length - 1}/${object.size}`;
      responseHeaders['Content-Length'] = String(length);
    }
    return new Response(object.body ?? null, {status: part ? 206 : 200, headers: responseHeaders});
  }
};

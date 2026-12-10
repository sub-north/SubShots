import test from 'node:test';
import assert from 'node:assert/strict';
import player from './player.mjs';
import publisherCallback from './publisher-callback.mjs';

const id = Math.floor(Date.now()/1000 + 600) + '-' + '8f'.repeat(16);
const key = 'subclips/' + id + '.mp4';
function fixture(expires = new Date(Date.now() + 60000).toISOString()) {
  const objects = new Map([[key, {size: 4, customMetadata: {expires}}]]);
  const env = {CLIPS: {
    head: async k => objects.get(k),
    get: async (k, options) => {
      const item = objects.get(k);
      if (!item) return null;
      const partial = options.range?.get('range') === 'bytes=1-2';
      return {...item, body: new Response(partial ? 'bc' : 'abcd').body,
        range: partial ? {offset: 1, length: 2} : undefined};
    }
  }};
  const fetch = (route, init) => player.fetch(new Request('https://example.test/' + route + '/' + id, init), env);
  return {fetch, objects};
}

test('watch page, seek, HEAD and deletion', async () => {
  const {fetch, objects} = fixture();
  assert.match(await (await fetch('watch')).text(), new RegExp('/media/' + id));
  const seek = await fetch('media', {headers: {Range: 'bytes=1-2'}});
  assert.equal(seek.status, 206);
  assert.equal(seek.headers.get('content-range'), 'bytes 1-2/4');
  assert.equal(await seek.text(), 'bc');
  assert.equal((await fetch('media', {method:'HEAD'})).headers.get('content-length'), '4');
  objects.delete(key);
  assert.equal((await fetch('watch')).status, 404);
  assert.equal((await fetch('media')).status, 404);
});

test('expired and malformed keys fail closed before bucket access', async () => {
  for (const expiry of ['1000000000', 'invalid', '']) {
    const fetch = (route,init) => player.fetch(new Request('https://example.test/'+route+'/'+expiry+'-'+'8f'.repeat(16),init), {});
    for (const route of ['watch','media']) {
      assert.equal((await fetch(route)).status, 404);
      assert.equal((await fetch(route, {method:'HEAD'})).status, 404);
    }
  }
});

test('public route rejects mutation', async () => {
  assert.equal((await fixture().fetch('media', {method:'DELETE'})).status, 405);
});

test('OAuth callback forwards only the authorization response to the fixed loopback receiver', async () => {
  const request = new Request('https://player.example/oauth/callback?code=sample&state=nonce&next=https://other.invalid');
  const response = await publisherCallback.fetch(request);
  assert.equal(response.status, 302);
  assert.equal(response.headers.get('location'), 'http://127.0.0.1:42791/callback?code=sample&state=nonce');
  assert.match(response.headers.get('cache-control'), /no-store/);
  assert.equal(response.headers.get('referrer-policy'), 'no-referrer');
});

test('publisher only serves the callback and customer player exposes its version', async () => {
  const req = new Request('https://worker.invalid/.well-known/subclips-player');
  assert.equal((await publisherCallback.fetch(req)).status,404);
  assert.equal(await (await player.fetch(req,{})).text(),'subclips-player-v1');
});

test('hourly cleanup deletes only expired Sub Clips keys across pages', async () => {
  const gone = 'subclips/1000000000-' + 'ab'.repeat(16) + '.mp4';
  const removed = [];
  await player.scheduled({}, {CLIPS:{
    list: async ({cursor}) => cursor
      ? {objects:[{key:gone}],truncated:false}
      : {objects:[{key},{key:'unrelated'}],truncated:true,cursor:'next'},
    delete: async keys => removed.push(...keys)
  }});
  assert.deepEqual(removed,[gone]);
});

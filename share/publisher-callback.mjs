import player from './player.mjs';

// Deploy on the developer-owned HTTPS origin registered with Cloudflare.
export default {
  fetch(request) {
    if (new URL(request.url).pathname !== '/oauth/callback') return new Response(null, {status:404});
    return player.fetch(request, {});
  }
};

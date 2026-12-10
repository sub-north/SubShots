# Batch 2 · First-user acceptance candidate

Start the Windows release and choose **Local only** or **Local + Share**. Local recording works immediately. Choose **Sharing** to change your mind later. Connecting an account and uploading are separate actions.

## First launch

1. Choose **Local + Share**. **Create Account** opens Cloudflare signup in the default browser. After email verification, return and choose **Continue after signup**. **Link Existing Account** goes directly to the publisher's OAuth consent flow.
2. Sub Clips discovers accessible accounts through the paginated accounts API. It selects a sole account or lets you choose by name. [Account discovery](https://developers.cloudflare.com/api/accounts/methods/list/)
3. If R2 requires activation, choose **Review billing in Cloudflare**. Review and approve checkout in your own browser, then return and choose **Check activation**. [Cloudflare R2 checkout](https://developers.cloudflare.com/r2/get-started/) · [R2 pricing](https://developers.cloudflare.com/r2/pricing/)
4. **Approve sharing setup** creates a dedicated private bucket, deploys the app's read-only player, configures hourly expiry cleanup and enables its public player address. Setup reuses your existing workers.dev subdomain or registers one when absent. An interruption can be resumed. Each upload is a separate action. The app checks the bucket inventory and public player marker before marking the connection ready. [Workers pricing](https://developers.cloudflare.com/workers/platform/pricing/)
5. Choose a short H.264 MP4, optionally trim a copy, upload it, and copy the watch link. Test playback and seeking in a private browser window. Delete the cloud copy and check that the link stops working and the original still plays locally.

The app encrypts the connection and pending setup with Windows current-user DPAPI. Disconnecting removes credentials. A separate encrypted resource locator lets this Windows profile find its existing shares after relinking. Other Windows profiles can use **Advanced Settings** to connect existing resources. Advanced Settings also supports a dedicated bucket token. Provider-side authorization revocation is available in the Cloudflare dashboard.

## Publisher setup and live acceptance

One developer-owned public OAuth client serves all standard installations. Publisher registration, DNS verification and callback deployment are pending. The candidate disables public linking when its build lacks publisher configuration. Local recording and the advanced path remain available.

### First private trial without a purchased domain

Use **Create Account** and verify the email in the browser. One Cloudflare account can host a **private-visibility** Sub Clips client and authorize its own members. No publisher DNS verification is required for that trial. Client registration, any callback deployment and R2 checkout are separate approvals. The developer prepares the client once and supplies the test build. The tester uses the ordinary **Link Existing Account** button. [Private and public clients](https://developers.cloudflare.com/fundamentals/oauth/create-an-oauth-client/)

1. With registration approval, first try the exact redirect URI `http://127.0.0.1:42791/callback` for a native client, authorization code, S256 PKCE and token authentication method `none`. Enable refresh-token support and request the registered offline scope for persistent access. The Windows receiver binds exclusively to IPv4 loopback before opening the browser. Cloudflare confirms S256 and supports registered redirect URIs. Its third-party client documentation does **not** explicitly promise an HTTP loopback exception. Only a real registration and consent round trip can confirm acceptance. [Provider metadata](https://dash.cloudflare.com/.well-known/openid-configuration) · [Create OAuth client API](https://developers.cloudflare.com/api/iam/oauth-clients/methods/create/) · [Native-app loopback redirects](https://www.rfc-editor.org/rfc/rfc8252#section-7.3)
2. If the provider requires HTTPS, deploy the small [publisher callback](share/publisher-callback.mjs) with its adjacent imported [module](share/player.mjs) to a developer-controlled Worker, with request logging disabled. It needs no R2 binding or billing activation for R2. Register the exact `https://<worker>.<account-subdomain>.workers.dev/oauth/callback` and use it in the test build. The Worker redirects the browser to the same loopback receiver. Cloudflare supplies the HTTPS hostname. [workers.dev routing](https://developers.cloudflare.com/workers/configuration/routing/workers-dev/)
3. Use the same build-time settings below for either redirect. When moving to general availability, use a DNS-controllable client-website domain for Cloudflare's TXT verification. The client website and registered callback are separate fields. A workers.dev route can serve callback traffic; it does not grant control of the publisher verification TXT record. Leave visibility private until the publisher approves making it public.

In the local browser integration test, real Edge navigated both callback paths, Windows received and validated state, and a mock token endpoint checked the original PKCE verifier. The HTTPS Worker was emulated over local HTTP. Neither a Cloudflare-issued token nor the hosted TLS route was tested. Run `share/browser-callback.test.ps1` under Windows PowerShell 5.1.

Wrangler 4.172.1 successfully bundled the relay using [the publisher configuration](share/publisher.wrangler.toml) in dry-run mode. A separate test ran the bundled callback and production player inside Cloudflare's local workerd with emulated R2. A real MP4 matched byte-for-byte, byte-range playback returned HTTP 206, and deleting the object made both watch and media return 404. [Runtime test](share/workerd.test.mjs)

The Windows candidate at `src-tauri/target/publisher-candidate/release/clipflow.exe` has SHA-256 `FCEB72A62C87E12F39F521B3B15EEA9BDB13F4700B3DA5C641ACFBB2FF861B0B`. Its Studio was launched with isolated recorder pipes and a disposable WebView2 profile. The packaged native bridge confirmed publisher registration was unconfigured. The incumbent recorder remained live throughout. This executable has no new recording benchmark.

### Public release

With the developer's approval, deploy [the publisher callback](share/publisher-callback.mjs) on an owned HTTPS domain with request logging disabled. Register the exact URL ending in `/oauth/callback`. Set authorization code, S256 PKCE and token endpoint authentication `none`. Verify ownership of the client URL domain, provide the required client name, logo and URL, review permissions, and approve permanent promotion to public visibility. The callback forwards the authorization response to the fixed local desktop receiver. The desktop verifies state and exchanges the code using its verifier. [Registration and domain verification](https://developers.cloudflare.com/fundamentals/oauth/create-an-oauth-client/) · [Provider endpoints](https://developers.cloudflare.com/fundamentals/oauth/integrate-with-cloudflare/)

Use the authenticated scope catalog at registration. Resource creation requires **Workers R2 Storage Write** and **Workers Scripts Write**. Check the exact supported OAuth scope identifiers, accessible account enumeration and actual consent text on the first live account. Build the release with `SUBCLIPS_OAUTH_CLIENT_ID`, `SUBCLIPS_OAUTH_CALLBACK` and space-separated `SUBCLIPS_OAUTH_SCOPES`. These are public build settings. End users never supply them in standard onboarding. [Bucket creation](https://developers.cloudflare.com/api/r2/buckets/methods/create/) · [Worker module uploads](https://developers.cloudflare.com/workers/configuration/multipart-upload-metadata/) · [Account subdomain](https://developers.cloudflare.com/api/workers/subdomains/methods/update/) · [Worker publication](https://developers.cloudflare.com/api/resources/workers/subresources/scripts/) · [Cron triggers](https://developers.cloudflare.com/api/workers/scripts/schedules/methods/update/)

**Offline evidence.** The Windows provisioning test covers account pagination, single and multiple accounts, missing subscription, explicit setup approval, multipart player binding, interrupted deployment, existing subdomain reuse and relinking. The Edge test drives the React controls through signup, linking, checkout handoff, provisioning approval, upload, copying the link and deletion with mocked IPC. Run `share/managed-onboarding.test.ps1` under Windows PowerShell 5.1 and `share/onboarding.test.ps1` under PowerShell 7. The earlier recording trials below describe the previous executable.

**Live acceptance pending.** Verify signup and public-client consent using a separate end-user account, approve any billing directly, provision resources, upload a clip, share and open its public link, then delete it. Record the granted permissions and the public watch/media responses before tagging Batch 2.

## Limits and expiry

Links expire after the selected 1–30 days. The Worker checks the expiry encoded in each opaque share key on every new watch or media request. With its cron configured, it also removes expired objects hourly. Manual deletion invalidates future requests immediately. Previously downloaded data remains with its recipient.

The desktop enforces a default 1 GiB storage allowance for Sub Clips objects, configurable in MiB, and a 300 MB per-upload limit matching Cloudflare's HTTP object endpoint. It lists all pages before checking quota. The allowance applies to uploads from this PC and is not an account-wide billing cap. Concurrent uploads from other devices, viewer read requests, other objects and provider-side storage or operations can affect usage independently. [Cloudflare object upload API](https://developers.cloudflare.com/api/r2/objects/methods/put/)

## Verification

- Mocked provider: `share/workflow.test.ps1` exercises the consent challenge, stale callback rejection, token exchange and refresh rotation, real DPAPI persistence, object inventory, explicit upload, quota rejection, deletion, fallback and unlink.
- Loopback HTTP integration: `share/media-workflow.test.ps1 -Clip <finished-trimmed.mp4> -FFprobe <ffprobe.exe>` runs the production object operations with a local transport and the actual player with a mock R2 binding. It checks a real trimmed MP4's decoded stream against the original and requires two 404s after deletion.
- Player unit tests: `node --test share/player.test.mjs` covers playback, byte ranges, HEAD, expiry, deletion, public write rejection, the fixed OAuth callback and paginated expiry cleanup.
- Live Cloudflare acceptance is pending. The Batch 2 completion tag is reserved until the user links their account, uploads, shares a working URL and deletes the clip.

The Windows release built from the candidate saved three H.264/AAC replays on the motion fixture. All 2,842 decoded frames were distinct, at 60.00 FPS, with zero timestamp gaps above 25 ms. The recorder used 0.069 CPU cores and a median 89.3 MiB working set. Closing Studio twice left zero WebView2 children both times. The trial exercised sharing status through the real Studio IPC. Set `SUBCLIPS_TEST_SHARING_STATUS=1` to include that check when repeating the Studio smoke benchmark.

The automated Windows Rust and frontend suites passed (48 and 61 tests). A headless Edge run of `share/onboarding-test.html` exercised the real React controls with a mocked native bridge and clipboard, including local-only startup, linking controls, optional trim, explicit upload, copying the returned URL and confirmed deletion. Provider consent and public playback still require the first live account.

After a correction to network-library path handling, the final executable SHA-256 was `2D05245BC0F2320B8426C2595D94B900E83CB66115A4731AEED04EAB642C7981`. One three-clip trial measured 58.92 decoded FPS and 58.34 distinct FPS. It had 27 repeated frames, one 852.88 ms gap and two Windows GPU color-conversion errors. The cause is unresolved.

A subsequent back-to-back test used the saved Batch 1 release, then this exact executable on the same Windows desktop. Each saved three 3440×1440 H.264 replays. Both released all Studio WebView2 children on close.

| Metric | Batch 1 control | Batch 2 candidate |
| --- | ---: | ---: |
| Decoded FPS | 60.00 | 60.00 |
| Distinct motion FPS | 59.41 | 60.00 |
| Repeated frames | 27 / 2,769 | 0 / 2,778 |
| Timestamp gaps above 25 ms | 0 | 0 |
| CPU cores | 0.057 | 0.066 |
| Median working set, MiB | 88.7 | 90.3 |

Local evidence is under `src-tauri/target/subclips-diagnostics/` in `batch2-first-user`, `batch2-control-quiet` and `batch2-candidate-quiet`. Each includes the executable fingerprint, recording logs, MP4s and measurements. These trials measured recording with Studio closed. Live transfer performance remains unmeasured.


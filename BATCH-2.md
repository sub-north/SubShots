# Batch 2 · First-user acceptance candidate

Start the Windows release and choose **Local only** or **Local + Share**. Local recording works immediately. Choose **Sharing** to change your mind later. Connecting an account and uploading are separate actions.

## First account and deployment

1. Create a Cloudflare account and verify the email address. Stop there until you have reviewed the R2 and Workers terms. The desktop app does not register clients, enable a subscription, create buckets or deploy Workers. [Cloudflare signup](https://dash.cloudflare.com/sign-up)
2. With your explicit approval, enable R2 and create one private, dedicated standard-storage bucket. Leave public bucket access disabled. Record its name and the account ID. [R2 setup](https://developers.cloudflare.com/r2/get-started/) · [R2 pricing](https://developers.cloudflare.com/r2/pricing/)
3. With deployment approval, create a Worker from [player.mjs](share/player.mjs), bind the existing bucket as **CLIPS**, and configure the hourly cron shown in [wrangler.example.toml](share/wrangler.example.toml). Enable its HTTPS hostname. Workers requests, scheduled execution and R2 operations may count toward usage. Do not enable persistent request logs for bearer watch links or OAuth callbacks. [Worker bindings](https://developers.cloudflare.com/r2/api/workers/workers-api-usage/) · [Workers pricing](https://developers.cloudflare.com/workers/platform/pricing/)
4. With registration approval, use **Manage Account → OAuth clients**. For this first test choose private visibility, authorization code, public native client, S256 PKCE, token endpoint authentication **none**, and refresh-token grant if available. Register the exact HTTPS player origin followed by `/oauth/callback`. Configure only the object read/list/write/delete permission corresponding to **Workers R2 Storage Bucket Item Write**, scoped to the test bucket where supported. Check the actual scope picker and consent screen. If the granular permission is unavailable, pause before widening access. Public distribution has a separate domain-verification requirement. [Cloudflare client registration](https://developers.cloudflare.com/fundamentals/oauth/create-an-oauth-client/) · [OAuth endpoints](https://developers.cloudflare.com/fundamentals/oauth/integrate-with-cloudflare/) · [R2 permissions](https://developers.cloudflare.com/r2/api/tokens/)
5. In **Local + Share**, enter the account ID, bucket, HTTPS player origin and public client ID. Click **Link Cloudflare**. Consent in the system browser. The HTTPS callback sends the code and state to the desktop's loopback listener. The desktop validates the random state, exchanges the code with its PKCE verifier and lists objects before saving the link. Credentials are encrypted with Windows current-user DPAPI. Never enter a client secret. The advanced alternative accepts a bucket-scoped object read/write **API token value**. S3 access key pairs are a different credential format.
6. Choose a short H.264 MP4 for broad browser playback. Optionally select **Trim a copy** and set the range. Click **Upload selected clip**, then **Copy watch link**. Open it in a private browser window and seek. A recipient needs only the link. Codec playback depends on the recipient's browser.
7. Under **Sharing**, delete the cloud copy and confirm. Reopen the watch link and media URL in a fresh tab. Both should report unavailable. Verify the original still plays locally. **Unlink on this PC** forgets local credentials. Cloudflare dashboard authorization management controls provider-side revocation.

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


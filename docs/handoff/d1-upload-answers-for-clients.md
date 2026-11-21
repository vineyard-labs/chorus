# Upload answers the clients must read before D1's server ships

From the second review of lane D1 (GLM, finding 3; 2026-11-20). D1's branch
(`t3/stream-blobs-parallel-pushes`) changes what `HEAD` and `PUT /blobs/{sha256}` can answer
(API.md §5). The web client reads every answer below since `324c99fe`
(`web/src/lib/sync/uploads.ts`). **The Android uploader does not**, and must before this server is
deployed, or a refused upload is retried for ever by WorkManager's backoff.

## What changed on the server

| Request | Answer | Meaning | What the client must do |
| --- | --- | --- | --- |
| `HEAD` | `507`, **no body** | every byte of this account's upload was on disk, but finishing it would take the account over its quota (D-167). The server has dropped the part and its row. | Treat as `quota`: set the file aside (do not retry), as for a `PUT` 507. |
| `PUT` (any chunk) | `507 {"error":{"code":"quota","retry":false}}` | over the stored-file quota, at the first chunk, at the last, or when a retry finishes a rename a crash interrupted (review round 2, Sol-5) | set the file aside; it is retried after the owner frees space or raises the quota |
| `PUT` (any chunk, the last included) | `403 {"error":{"code":"suspended","retry":false}}` | the account is suspended (D-167). Since round 2 (Sol-6) the last chunk is checked again after its bytes are hashed; the part and its row are **kept**, so after a resume a `HEAD` finishes the upload. | set the file aside until the account is resumed; do not delete the local file |
| `HEAD` | `404` while suspended | a suspended account has nothing to resume (it would be a write) | the `PUT` that follows carries `403 suspended` |
| `PUT` | `409 upload_offset_conflict` | another request owns this upload, the offset moved, or (round 2, Sol-1) another account's verified rename of the same bytes is being finished | re-`HEAD` and resume from its offset; retryable |
| `PUT` | `429 too_many_uploads` | 16 unfinished uploads (or proofs of another account's file, round 2 Sol-4) are already open | retry later, after one finishes or expires |
| `PUT` (another account's stored file) | `202` / `201` / `400 hash_mismatch` | the same answers as a new upload: the bytes are compared, and the caller then holds the file (D-119). The quota is charged at the declared size until the proof completes (Sol-4). | as for a new upload |

## Android today

`android/app/src/main/kotlin/garden/vayne/chorus/data/Blobs.kt`, `send()`: `HEAD` accepts 200,
403, 206 and 404, and throws `IOException` on anything else; `PUT` throws on any status outside
200/201/202. Both throw into `UploadWork`, which retries with backoff. So:

- a bodyless `HEAD 507` throws, the retry's `HEAD` then answers 404 (the upload was dropped), the
  first `PUT` answers 507 again, and the loop repeats until the quota changes;
- a `PUT 403 suspended` or `507 quota` is retried the same way.

Old clients do converge on the data (nothing is lost and nothing is stored over the limit); they
only waste requests and battery. The fix is the web client's: read `error.code`/`error.retry` from the `PUT`
body, treat a `HEAD 507` as `quota`, and move the queue on to the next file (`UploadRefused` in
`uploads.ts` is the model).

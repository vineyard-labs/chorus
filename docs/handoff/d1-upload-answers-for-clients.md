# Upload answers the clients must read before D1's server ships

From the second review of lane D1 (GLM, finding 3; 2026-11-20). D1's branch
(`t3/stream-blobs-parallel-pushes`) changes what `HEAD` and `PUT /blobs/{sha256}` can answer
(API.md §5). The web client reads every answer below since `324c99fe`
(`web/src/lib/sync/uploads.ts`). **The Android uploader does not**, and must before this server is
deployed, or a refused upload is retried for ever by WorkManager's backoff.

## What changed on the server

| Request | Answer | Meaning | What the client must do |
| --- | --- | --- | --- |
| `HEAD` | `507`, **no body** | every byte of this account's upload was on disk, but finishing it would take the account over its quota (D-167). Since round 6 the part and its row are **kept**, and the same `HEAD` finishes the upload once the quota allows it. | Treat as `quota`: set the file aside (do not retry in a loop). A later `HEAD` may answer `200` by itself once the owner frees space. |
| `PUT` (any chunk) | `507 {"error":{"code":"quota","retry":false}}` | over the stored-file quota, at the first chunk, at the last, or when a retry finishes a rename a crash interrupted (review round 2, Sol-5). Round 6: a complete, verified upload is kept, never deleted. | set the file aside; it is retried after the owner frees space or raises the quota |
| `PUT` (any chunk, the last included) | `403 {"error":{"code":"suspended","retry":false}}` | the account is suspended (D-167). Since round 2 (Sol-6) the last chunk is checked again after its bytes are hashed; the part and its row are **kept**, so after a resume a `HEAD` finishes the upload. | set the file aside until the account is resumed; do not delete the local file |
| `HEAD` | `404` while suspended | a suspended account has nothing to resume (it would be a write) | the `PUT` that follows carries `403 suspended` |
| `PUT` | `409 upload_offset_conflict` | another request owns this upload, or the offset moved. Since round 6 (D-455) another account's halted upload of the same file is **no longer** a 409: a hash-verified sender takes the rename record over and gets the absent hash's answer. | re-`HEAD` and resume from its offset; retryable |
| `PUT` | `429 too_many_uploads` | 16 unfinished uploads (or proofs of another account's file, round 2 Sol-4) are already open | retry later, after one finishes or expires |
| `PUT` (another account's stored file) | `202` / `201` / `400 hash_mismatch` | the same answers as a new upload: the bytes are compared, and the caller then holds the file (D-119). The quota is charged at the declared size until the proof completes (Sol-4). | as for a new upload |
| `PUT` / `HEAD` | `500` | a blob path cannot be inspected right now (an I/O error, a path that is not a file). Round 6: nothing is deleted for it; the upload stays and the next request or the expiry sweep retries. | treat as retryable; do not delete the local file |

## Android today

`android/app/src/main/kotlin/garden/vayne/chorus/data/Blobs.kt`, `send()`: `HEAD` accepts 200,
403, 206 and 404, and throws `IOException` on anything else; `PUT` throws on any status outside
200/201/202. Both throw into `UploadWork`, which retries with backoff. So:

- a bodyless `HEAD 507` throws, and the retry's `HEAD` answers the same 507 (since round 6 the
  upload is kept), so it loops until the quota changes;
- a `PUT 403 suspended` or `507 quota` is retried the same way.

Old clients do converge on the data (nothing is lost and nothing is stored over the limit); they
only waste requests and battery. The fix is the web client's: read `error.code`/`error.retry` from the `PUT`
body, treat a `HEAD 507` as `quota`, and move the queue on to the next file (`UploadRefused` in
`uploads.ts` is the model).

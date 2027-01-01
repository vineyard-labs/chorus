<script lang="ts">
  // "Stop sharing?" (I3x A13), asked the same way from the sheet and from "Other shared remaps".
  import { SHARE_COPY, stopBody } from '../remap-share';
  import type { RemapSharePage, ShareNames } from '../remap-share-page.svelte';
  import ConfirmSheet from './kit/ConfirmSheet.svelte';

  let { page, remapId, names, layer = 0, onstopped, onclose }: {
    page: RemapSharePage; remapId: string; names: ShareNames; layer?: number; onstopped: () => void; onclose: () => void;
  } = $props();

  async function stop() {
    const res = await page.stop(remapId, names);
    onclose();
    if (res?.ok) onstopped();
  }
</script>

<ConfirmSheet danger {layer} title={SHARE_COPY.stop.title} message={stopBody(names.from, names.to)} confirm={SHARE_COPY.stop.confirm}
  cancel={SHARE_COPY.stop.cancel} busy={page.busy(remapId) === 'stop'} onconfirm={stop} {onclose} />

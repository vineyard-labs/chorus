<script lang="ts">
  // The status line beside a name (IDENTITY §5.9, slice I1): the member's state note as one quiet,
  // ellipsised line, the full text on hover and for screen readers. Absent when there is none (the
  // caller passes `statusLines(...)`'s answer, which is empty once a state has cleared on leave).
  let { text, class: cls = '' }: { text?: string | null; class?: string } = $props();
</script>

{#if text}<span class="status-line {cls}" title={text}>{text}</span>{/if}

<style>
  .status-line { display: block; min-width: 0; color: var(--ink-3); font-size: var(--fs-xs); line-height: 1.35; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
</style>

<script lang="ts">
  // Who keeps the private chats of someone who ended open (IDENTITY §4.5, I3m): one member, or nobody. The sheet shows it
  // only beside an ended change, and only while the account may write one (`ident4m`).
  import type { MemberRow } from '../data';
  import RemapMembers from './RemapMembers.svelte';
  import SectionLabel from './kit/SectionLabel.svelte';

  let { members, chosen, dark = false, onchoose }: {
    members: MemberRow[]; chosen: string | null; dark?: boolean; onchoose: (id: string | null) => void;
  } = $props();
  const TITLE = 'Temporary maintainer (optional)';
</script>

<SectionLabel label={TITLE} />
<p>Keeps private chats open instead of closing them. Doesn't take over relationships.</p>
<RemapMembers label={TITLE} {dark} {members} chosen={chosen ? [chosen] : []} ontoggle={(id) => onchoose(id === chosen ? null : id)} />

<style>
  p { margin: 0; padding-inline: var(--s-1); color: var(--ink-3); font-size: var(--fs-sm); line-height: 18px; overflow-wrap: anywhere; }
</style>

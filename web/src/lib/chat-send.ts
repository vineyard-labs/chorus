import type { Entity } from './core';
import type { SendCheckResult } from './chat-visible';

export interface PendingAttachmentDraft {
  file: File;
  alt: string;
  spoiler: boolean;
}

export interface StagedAttachmentPayload {
  blob_hash: string;
  filename: string;
  mime: string;
  size: number;
  thumb_blob_hash?: string;
  alt_text: string;
  is_spoiler: boolean;
}

export interface SendSnapshot {
  channelId: string;
  scope: string;
  switchSeq: number;
  signature: string;
  authors: string[];
  text: string;
  entities: Entity[];
  segments?: unknown[];
  pending: PendingAttachmentDraft[];
  replyToId?: string;
  quote?: unknown;
  cw?: string;
  visibility?: { mode: 'members'; member_ids: string[] } | { mode: 'system_only' };
  poll?: unknown;
  handover?: unknown;
  sentOffline?: boolean;
}

export interface StagedSendResult {
  sent: boolean;
  aborted: boolean;
  reason?: string;
}

/**
 * Execute an asynchronous attachment-staging send using only the frozen [snap] captured when Send
 * was pressed. Re-validates both the active composer revision (`isLiveValid`) and latest server
 * state (`checkNow`) after awaiting blob staging so switching rooms or changing drafts in flight
 * can never send another room's draft or clear the wrong composer.
 */
export async function executeStagedSend(
  snap: SendSnapshot,
  deps: {
    stagePending: (items: readonly PendingAttachmentDraft[]) => Promise<StagedAttachmentPayload[]>;
    isLiveValid: () => boolean;
    checkNow: () => SendCheckResult;
    createOp: (kind: string, scope: string, id: string, payload: Record<string, unknown>) => void;
    newId: () => string;
    clearSnapDraft: (channelId: string) => void;
    afterSend?: () => void;
  },
): Promise<StagedSendResult> {
  const staged = await deps.stagePending(snap.pending);
  if (!deps.isLiveValid()) {
    return { sent: false, aborted: true };
  }
  const latestCheck = deps.checkNow();
  if (!latestCheck.ok) {
    return { sent: false, aborted: false, reason: latestCheck.reason ?? 'This chat is no longer available.' };
  }
  const attachmentIds: string[] = [];
  for (const payload of staged) {
    const id = deps.newId();
    deps.createOp('attachment.create', snap.scope, id, payload as unknown as Record<string, unknown>);
    attachmentIds.push(id);
  }
  deps.afterSend?.();
  deps.createOp('message.send', snap.scope, deps.newId(), {
    channel_id: snap.channelId,
    authors: latestCheck.authors,
    text: snap.text,
    entities: snap.entities,
    ...(snap.segments && snap.segments.length > 1 ? { segments: snap.segments } : {}),
    ...(attachmentIds.length ? { attachments: attachmentIds } : {}),
    ...(snap.replyToId ? { reply_to: snap.replyToId } : {}),
    ...(snap.quote !== undefined ? { quote: snap.quote } : {}),
    ...(snap.cw ? { cw: snap.cw } : {}),
    ...(snap.visibility ? { visibility: snap.visibility } : {}),
    ...(snap.poll !== undefined ? { poll: snap.poll } : {}),
    ...(snap.handover !== undefined ? { handover: snap.handover } : {}),
    ...(snap.sentOffline !== undefined ? { sent_offline: snap.sentOffline } : {}),
  });
  deps.clearSnapDraft(snap.channelId);
  return { sent: true, aborted: false };
}

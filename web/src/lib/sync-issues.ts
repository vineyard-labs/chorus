// What the Sync issues page says about an op the server refused (Figma F10.4; Android SyncIssues).
import type { SyncIssue } from './sync/client';

const TITLES: Record<string, string> = {
  'message.create': 'Message not sent', 'message.edit': 'Edit not saved', 'post.create': 'Post not saved',
  'post.edit': 'Edit not saved', 'reaction.add': 'Reaction not sent',
  'remap.create': 'Remap not recorded', 'remap.reverse': 'Remap not reversed',
};

export const issueTitle = (issue: SyncIssue): string => TITLES[issue.kind] ?? `${issue.kind.replaceAll('.', ' ')} not saved`;
/** What a refusal leaves behind, when that isn't plain from the title (IDENTITY §4.11: the remap's
 * companions were taken before the server refused it). */
export const issueNote = (issue: SyncIssue): string =>
  issue.kind === 'remap.create' ? 'Nobody reads as anyone else. Members it created or archived stay that way.' : '';
export const issueText = (issue: SyncIssue): string => (typeof issue.payload.text === 'string' ? issue.payload.text : '');

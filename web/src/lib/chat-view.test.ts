import { describe, expect, it } from 'vitest';
import type { MessageRow } from './data';
import {
  draftKey,
  emojiCompletionQuery,
  emojiDrawRect,
  emojiInsertFrom,
  extractRoomLinks,
  formatHeadTitle,
  formatTagOf,
  parseStoredDraft,
  sharingOutward,
  slowModeLabel,
} from './chat-view';

describe('chat-view helpers', () => {
  it('scopes draft keys and parses stored drafts safely', () => {
    expect(draftKey('acc-1', 'ch-2')).toBe('chorus.chat.draft:acc-1:ch-2');
    expect(parseStoredDraft(null)).toEqual({ text: '', entities: [] });
    expect(parseStoredDraft('not json')).toEqual({ text: '', entities: [] });
    expect(parseStoredDraft('{"text":"hi","entities":[{"type":"bold","offset":0,"length":2}]}')).toEqual({
      text: 'hi',
      entities: [{ type: 'bold', offset: 0, length: 2 }],
    });
  });

  it('finds custom emoji completion ranges and crop rectangles', () => {
    expect(emojiCompletionQuery('hi :ka_w', 8)).toBe('ka_w');
    expect(emojiCompletionQuery('12:30', 5)).toBeNull();
    expect(emojiInsertFrom('hi :ka', 6)).toBe(3);
    expect(emojiDrawRect(256, 128, 1, 0, 0)).toEqual({ x: -64, y: 0, width: 256, height: 128 });
  });

  it('computes outward sharing, slow mode labels, head titles, and tags', () => {
    const spaces = [{ id: 's-int', kind: 'internal' }, { id: 's-pub', kind: 'shared' }];
    expect(sharingOutward('c1', 'c1', 's-pub', 's-int', spaces, false, false)).toBe(false);
    expect(sharingOutward('c2', 'c1', 's-pub', 's-int', spaces, false, false)).toBe(true);
    expect(sharingOutward('c2', 'c1', 's-int', 's-int', spaces, false, false)).toBe(false);
    expect(sharingOutward('c2', 'c1', 's-pub', 's-pub', spaces, true, false)).toBe(true);

    expect(slowModeLabel(30)).toBe('30 s');
    expect(slowModeLabel(120)).toBe('2 min');
    expect(slowModeLabel(7200)).toBe('2 h');

    expect(formatHeadTitle(false, { kind: 'channel', name: 'general' }, 'internal', 'general')).toBe('# general');
    expect(formatHeadTitle(true, { kind: 'channel', name: 'general' }, 'internal', 'general')).toBe('general');
    expect(formatHeadTitle(false, { kind: 'channel', name: 'dm' }, 'dm', 'Alex')).toBe('Alex');

    const layers = new Map([['front', 'Fronting'], ['co', 'Co-con']]);
    expect(formatTagOf({ account_id: 'other' }, 'shared', 'me', [{ id: 'other', display_name: 'Fox', handle: 'fox' }], [], [], 'front', layers)).toBe('Fox');
    expect(formatTagOf({}, 'internal', 'me', [], ['m1'], [{ subject_type: 'member', subject_id: 'm1', level: 'co' }], 'front', layers)).toBe('co-con');
    expect(formatTagOf({}, 'internal', 'me', [], ['m1'], [{ subject_type: 'member', subject_id: 'm1', level: 'front' }], 'front', layers)).toBeUndefined();
  });

  it('extracts unspoilered http/https room links in reverse order', () => {
    const msg = (id: string, text: string, entities: MessageRow['entities'], cw?: string): MessageRow => ({
      id,
      channel_id: 'c1',
      account_id: 'me',
      authors: ['m1'],
      text,
      entities,
      cw,
      occurred_at: 1,
      segments: [],
      attachments: [],
      sent_offline: false,
      edited: false,
      deleted: false,
      pinned: false,
    });
    const links = extractRoomLinks([
      msg('m1', 'see https://a.test', [{ type: 'url', offset: 4, length: 14 }]),
      msg('m2', 'hidden https://secret.test', [
        { type: 'spoiler', offset: 7, length: 19 },
        { type: 'url', offset: 7, length: 19 },
      ]),
      msg('m3', 'cw https://cw.test', [{ type: 'url', offset: 3, length: 15 }], 'spoilers'),
      msg('m4', 'go here', [{ type: 'text_link', offset: 3, length: 4, url: 'http://b.test' }]),
    ]);
    expect(links).toEqual([
      { id: 'm4:3', url: 'http://b.test', label: 'here' },
      { id: 'm1:4', url: 'https://a.test', label: 'https://a.test' },
    ]);
  });
});

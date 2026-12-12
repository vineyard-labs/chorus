import { expect, it } from 'vitest';
import type { MessageRow } from './data';
import { carryReply, takeReply } from './replyElsewhere';

it('hands a reply, and who is replying, to its own target once', () => {
  const message = { id: 'm' } as MessageRow;
  carryReply(message, 'dm', 'moss');
  expect(takeReply('other', 'space')).toBeNull();
  expect(takeReply('dm', 'space')).toEqual({ message, speaker: 'moss' });
  expect(takeReply('dm', 'space')).toBeNull();
  carryReply(message, 'space:friend');
  expect(takeReply('c', 'friend')).toEqual({ message, speaker: null });
});

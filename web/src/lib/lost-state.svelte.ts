// The lost chats (D-453) as the screens read them: the same object for as long as it says the same.
import { sync } from './sync/client';

export const lost = new (class { view = $state.raw(sync.lostChats()); })();
sync.subscribe(() => { lost.view = sync.lostChats(); });

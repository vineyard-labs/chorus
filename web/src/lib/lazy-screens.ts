import { fetchScreen } from './fetched-screens';

// The screens kept out of the script that opens the app (SPEC §9, D-156): each is its own file,
// fetched when first shown (ui/Lazy.svelte) or, sooner, once the page is idle.
export const screens = {
  insights: () => import('./ui/Insights.svelte'),
  composer: () => import('./ui/journal/Composer.svelte'),
  composerDialog: () => import('./ui/journal/ComposerDialog.svelte'),
  postThread: () => import('./ui/PostThread.svelte'),
  postStage: () => import('./ui/PostStage.svelte'),
  spacePermissions: () => import('./ui/SpacePermissions.svelte'),
  settings: () => import('./ui/SettingsShell.svelte'),
  stage: () => import('./ui/Stage.svelte'),
  newChat: () => import('./ui/NewChat.svelte'),
  channelEditor: () => import('./ui/ChannelEditor.svelte'),
  chatFolders: () => import('./ui/ChatFolders.svelte'),
  chatExclusions: () => import('./ui/ChatExclusions.svelte'),
  waiting: () => import('./ui/WaitingForYou.svelte'),
  friendSharing: () => import('./ui/FriendSharing.svelte'),
  friendNotify: () => import('./ui/FriendNotify.svelte'),
  bucket: () => import('./ui/BucketPage.svelte'),
  advancedSharing: () => import('./ui/AdvancedSharing.svelte'),
  memberEditor: () => import('./ui/MemberEditor.svelte'),
  friendProfiles: () => import('./ui/FriendProfiles.svelte'),
  friendPage: () => import('./ui/FriendPage.svelte'),
  fronts: () => import('./ui/Fronts.svelte'),
  layersDisplay: () => import('./ui/LayersDisplay.svelte'),
  frontReview: () => import('./ui/FrontReview.svelte'),
  trash: () => import('./ui/Trash.svelte'),
  lineage: () => import('./ui/ProfileLineage.svelte'),
  dual: () => import('./ui/DualSheet.svelte'),
  dualEnded: () => import('./ui/DualEnded.svelte'),
  relationships: () => import('./ui/ProfileRelationships.svelte'),
  relationMore: () => import('./ui/RelationMore.svelte'),
  remap: () => import('./ui/RemapList.svelte'),
  subsystemSwitches: () => import('./ui/SubsystemSwitches.svelte'),
  relationshipTypes: () => import('./ui/RelationshipTypes.svelte'),
  typeEditor: () => import('./ui/RelationshipTypeEditor.svelte'),
};

/**
 * Fetch every lazy screen while the page is idle. After this an open page no longer depends on the
 * files of the version it was loaded from, which a deploy removes from the server and the cache.
 */
export function warmScreens(): void {
  const idle = window.requestIdleCallback ?? ((f: () => void) => setTimeout(f, 200));
  idle(() => { for (const load of Object.values(screens)) fetchScreen(load).catch(() => {}); });
}

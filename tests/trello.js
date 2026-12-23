// The same names as the Node version's trello.js, answered by the program.
import { ask, askNow, hooks } from './bot.js';
import { issues } from './db.js';
const NAMES = ['created', 'updated', 'deleted', 'moved', 'renamed', 'replied', 'answers'];
const use = ({ onMove, onRename, onReply }) => Object.assign(hooks, {
  move: async (id, to) => { await onMove?.(issues.get(id), to); return true; },
  rename: async (id, title) => { await onRename?.(issues.get(id), title); return true; },
  reply: async (id, text) => (onReply ? onReply(issues.get(id), text) : ''),
});
hooks.lookup = async () => { throw new Error('Unknown User'); };
export const setTrelloGap = () => {};
export const setTrelloWait = (ms) => { process.env.TRELLO_WAIT_MS = String(ms); };
export const setTrelloLookup = (fn) => { hooks.lookup = fn; };
export const trelloEnabled = () => askNow('trelloEnabled');
export const replyIn = (t) => askNow('replyIn', t);
export const mergeInfo = (a, b) => askNow('mergeInfo', a, b);
export const trelloTrouble = () => askNow('trouble');
export const checkTrello = async (h) => { use(h ?? {}); await ask('check', !h); };
export const syncTrello = async (h) => { use(h ?? {}); const r = await ask('sync', !h); return r && Object.fromEntries(NAMES.map((k, n) => [k, r[n]])); };

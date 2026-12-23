// The same names as the Node version's index.js, answered by the program.
import { ask, askNow, click } from './bot.js';
import { plain } from './sim.js';
export const client = { channels: {}, users: {}, options: { allowedMentions: { parse: [] } } }; // every message is checked for it in bot.js
export const handleInteraction = click;
export const threadWorkDone = async () => {}; // a click is only reported as finished after that
export const applyTrelloStatus = (it, to) => ask('trelloStatus', it.id, to);
export const applyTrelloTitle = (it, title) => ask('trelloTitle', it.id, title);
export const applyTrelloReply = async (it, text) => { const r = await ask('trelloReply', it.id, text); await ask('idle'); return r; };
export const panelPayload = (g) => plain(askNow('panel', g));

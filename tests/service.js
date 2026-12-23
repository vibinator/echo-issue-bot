// The same names as the Node version's service.js, answered by the program.
import { ask, askNow } from './bot.js';
import { issues, reports } from './db.js';
export const fileReport = (r) => { const f = askNow('file', r); return { ...f, issue: issues.get(f.id), report: reports.get(f.reportId) }; };
export const talkName = (it) => askNow('talkName', it.id);
export const talkIntro = (it) => askNow('talkIntro', it.id);
export const threadsMissing = (g) => askNow('missing', g);
export const mergeIssues = (a, b) => askNow('merge', a, b);
export const syncTalkThread = (_, it) => ask('syncTalk', it.id);
export const syncMessage = (_, it) => ask('syncCard', it.id);
export const threadSay = (_, it, text) => ask('threadSay', it.id, text);
export const catchUpThreads = (_, g, o) => ask('catchUp', g, !!o?.full);
export const postTalkHistory = (_, it) => ask('postHistory', it.id);
export const talkReport = (_, it, r) => ask('talkReport', it.id, r);
export const eraseUser = (_, g, u) => ask('erase', g, u);

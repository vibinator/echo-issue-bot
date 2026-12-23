import { askNow } from './bot.js';
export const renderIssue = (it, { back, viewer } = {}) => askNow('card', it.id, back ?? null, viewer ?? null);

import { askNow } from './bot.js';
export const privacyPayload = () => { const p = askNow('privacy', 'g1'); return { ...p, embeds: p.embeds.map((data) => ({ data })) }; };

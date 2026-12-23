import { setOcr } from './bot.js';
export const OCR_ENABLED = true;
export const setRecognizer = (fn) => { fn().then((text) => setOcr({ text }), () => setOcr({ fail: true })); };

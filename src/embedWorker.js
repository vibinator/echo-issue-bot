// Runs the sentence model on its own thread (started by embed.js). The model library does its work synchronously: on the bot's
// main thread, loading it or scoring a report would freeze everything for seconds, and every button pressed meanwhile would
// show "This interaction failed" (Discord only waits 3 seconds for an answer).
import { parentPort, workerData } from 'node:worker_threads';

const { model, cacheDir } = workerData;
try {
  const { pipeline, env } = await import('@huggingface/transformers');
  env.cacheDir = cacheDir;
  env.allowLocalModels = true;
  // One CPU core: by default the model takes them all, which on a small NAS leaves none for answering clicks.
  const pipe = await pipeline('feature-extraction', model, { dtype: 'q8', session_options: { intraOpNumThreads: 1, interOpNumThreads: 1 } });
  const pooling = model.includes('bge') ? 'cls' : 'mean';
  const vectorsOf = async (texts) => { const t = await pipe(texts, { pooling, normalize: true }); const d = t.dims[1]; return texts.map((_, n) => Float32Array.from(t.data.subarray(n * d, (n + 1) * d))); };
  parentPort.on('message', async ({ id, texts }) => {
    try { parentPort.postMessage({ id, vecs: await vectorsOf(texts) }); }
    catch (e) { parentPort.postMessage({ id, error: String(e?.message ?? e) }); }
  });
  parentPort.postMessage({ ready: true });
} catch (e) { parentPort.postMessage({ failed: String(e?.message ?? e) }); }
